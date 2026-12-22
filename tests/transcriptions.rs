//! The transcriptions' turn and clocks (`docs/boundary-api.md`, 「Transcriptions」): one runs at a time in the order
//! taken in, one past its clock fails and the next runs, and one its caller stops reading fails, waiting or running.
//! A call that waits is answered at the end and ends its transcription as it closes or the service stops, and a
//! service starting fails what an earlier one left.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use bmo_voice::client::{ClientFailure, VoiceClient};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::events::{Events, TRANSCRIPTION_ENDED};
use bmo_voice::http::{fail_left_transcriptions, router};
use bmo_voice::store::transcriptions;
use bmo_voice::wire::{Event, NewTranscription, Transcription};
use sea_orm::DatabaseConnection;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::Receiver;
use tokio::task::JoinHandle;

use super::briefings::{TOKEN, call, served_with};
use super::scratch::Scratch;
use super::synthesis_clocks::{HandClock, long_on};

/// A wait that only a broken service runs into.
const BROKEN: Duration = Duration::from_secs(30);

/// The service with a stand-in tool entry, which connects to this test for each transcription it is handed, says the
/// file's name and hears it only when told to.
struct Stand {
  engine: axum::Router,
  db: DatabaseConnection,
  hearings: TcpListener,
  events: Receiver<Event>,
  hand: Arc<HandClock>,
  context: Arc<Context>,
  service: Events,
  _scratch: Scratch,
}

async fn stand(spans: impl FnOnce(Clocks) -> Clocks) -> Stand {
  let scratch = Scratch::new().await;
  let hearings = TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let port = hearings.local_addr().expect("its address").port();
  let synth = scratch.root.join("synth");

  std::fs::create_dir_all(&synth).expect("the synth folder is made");
  std::fs::write(
    synth.join("voice-tool.py"),
    format!(
      r#"import json, socket, sys
name = json.load(sys.stdin)["arguments"]["files"][0]
held = socket.create_connection(("127.0.0.1", {port}))
held.sendall((name + "\n").encode())
if held.recv(1):
    print(json.dumps({{"structuredContent": {{"heard": [{{"heard": name}}]}}}}))
"#
    ),
  )
  .expect("the entry is written");

  let hand = HandClock::new();
  let mut served = served_with(&scratch, None, None, spans(long_on(&hand))).await;

  Arc::get_mut(&mut served.context).expect("the context is not shared yet").settings.synth = Some(synth);

  Stand {
    db: served.context.db.clone(),
    events: served.events.listen(),
    context: Arc::clone(&served.context),
    service: served.events.clone(),
    engine: router(served),
    hearings,
    hand,
    _scratch: scratch,
  }
}

impl Stand {
  async fn take_in(&self, file: &str) -> i64 {
    let asked = json!({ "language": "ko", "files": [file] });
    let (status, made) = call(&self.engine, "POST", "/transcriptions", Some(asked)).await;

    assert_eq!(status, StatusCode::CREATED, "{made}");

    made["id"].as_i64().expect("an id")
  }

  /// The routes on a port of their own, so a call can be closed as a caller closes it.
  async fn listen(&self) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let at = listener.local_addr().expect("its address");
    let engine = self.engine.clone();

    tokio::spawn(async move { axum::serve(listener, engine).await });

    format!("http://{at}")
  }

  /// Ends once the store holds the transcription, which a call that waits does not say until it ends.
  async fn taken_in(&self, id: i64) {
    let held = async {
      while transcriptions::get(&self.db, id).await.expect("the store reads").is_none() {
        tokio::time::sleep(Duration::from_millis(10)).await;
      }
    };

    tokio::time::timeout(BROKEN, held).await.expect("the transcription is taken in");
  }

  async fn state(&self, id: i64) -> String {
    transcriptions::get(&self.db, id)
      .await
      .expect("the store reads")
      .expect("the row")
      .state
  }

  /// The next hearing begun, which is `file`'s.
  async fn hearing(&self, file: &str) -> BufReader<TcpStream> {
    let (held, _) = tokio::time::timeout(BROKEN, self.hearings.accept())
      .await
      .expect("a hearing begins")
      .expect("it connects");
    let mut held = BufReader::new(held);
    let mut name = String::new();

    held.read_line(&mut name).await.expect("it says its file");
    assert_eq!(name.trim_end(), file);

    held
  }

  /// The next transcription to end is `id`, in `state`.
  async fn ended(&mut self, id: i64, state: &str) {
    loop {
      let event = tokio::time::timeout(BROKEN, self.events.recv())
        .await
        .expect("a transcription ends")
        .expect("the events read");

      if event.kind == TRANSCRIPTION_ENDED {
        assert_eq!(
          (&event.data["id"], &event.data["state"]),
          (&json!(id), &json!(state)),
          "{}",
          event.data
        );
        return;
      }
    }
  }
}

async fn hear(mut held: BufReader<TcpStream>) {
  held.write_all(b".").await.expect("the entry is told");
}

/// The hearing's process is gone: its connection closed with nothing more said.
async fn killed(mut held: BufReader<TcpStream>) {
  let read = tokio::time::timeout(BROKEN, held.read(&mut [0; 1]))
    .await
    .expect("the hearing's process ends")
    .expect("the connection reads");

  assert_eq!(read, 0);
}

#[tokio::test]
async fn transcriptions_run_one_at_a_time_in_the_order_taken_in() {
  let mut stand = stand(|clocks| clocks).await;
  let files = ["a.wav", "b.wav", "c.wav"];
  let mut ids = Vec::new();

  for file in files {
    ids.push(stand.take_in(file).await);
  }

  for (place, file) in files.iter().enumerate() {
    let held = stand.hearing(file).await;

    assert_eq!(stand.state(ids[place]).await, "running");

    for behind in &ids[place + 1..] {
      assert_eq!(stand.state(*behind).await, "waiting");
    }

    hear(held).await;
    stand.ended(ids[place], "done").await;
  }
}

#[tokio::test]
async fn a_transcription_past_its_clock_fails_and_the_next_runs() {
  let span = Duration::from_secs(10);
  let mut stand = stand(|clocks| Clocks {
    transcription: span,
    ..clocks
  })
  .await;
  let first = stand.take_in("a.wav").await;
  let second = stand.take_in("b.wav").await;
  let held = stand.hearing("a.wav").await;

  stand.hand.advance(span);
  killed(held).await;
  stand.ended(first, "failed").await;

  // Its clock counts from its own turn, not from when it was taken in.
  hear(stand.hearing("b.wav").await).await;
  stand.ended(second, "done").await;
}

#[tokio::test]
async fn a_transcription_its_caller_stops_reading_fails_waiting_or_running() {
  let span = Duration::from_secs(10);
  let mut stand = stand(|clocks| Clocks {
    caller_gone: span,
    ..clocks
  })
  .await;
  let running = stand.take_in("a.wav").await;
  let waiting = stand.take_in("b.wav").await;
  let held = stand.hearing("a.wav").await;

  // The first is read again and the second is not, so only the second's clock runs out.
  stand.hand.advance(span / 2);
  call(&stand.engine, "GET", &format!("/transcriptions/{running}"), None).await;
  stand.hand.advance(span / 2);
  stand.ended(waiting, "failed").await;
  assert_eq!(stand.state(running).await, "running");

  stand.hand.advance(span);
  killed(held).await;
  stand.ended(running, "failed").await;

  // The one that never had its turn was never heard.
  stand.take_in("c.wav").await;
  stand.hearing("c.wav").await;
}

/// A call for `file` that waits for its end.
fn waiting_call(address: &str, file: &str) -> JoinHandle<Result<Transcription, ClientFailure>> {
  let client = VoiceClient::new(address, Some(TOKEN.to_owned())).expect("the client takes the address");
  let asked = NewTranscription {
    language: "ko".to_owned(),
    files: vec![file.to_owned()],
    wait: true,
  };

  tokio::spawn(async move { client.create_transcription(&asked).await })
}

async fn close(call: JoinHandle<Result<Transcription, ClientFailure>>) {
  call.abort();
  assert!(call.await.is_err_and(|why| why.is_cancelled()));
}

async fn answer(call: JoinHandle<Result<Transcription, ClientFailure>>) -> Transcription {
  tokio::time::timeout(BROKEN, call)
    .await
    .expect("the call ends")
    .expect("it ran")
    .expect("it is answered")
}

#[tokio::test]
async fn a_call_that_waits_is_answered_at_the_end_and_has_no_callers_clock() {
  let span = Duration::from_secs(10);
  let stand = stand(|clocks| Clocks {
    caller_gone: span,
    ..clocks
  })
  .await;
  let waiting = waiting_call(&stand.listen().await, "a.wav");
  let held = stand.hearing("a.wav").await;

  stand.hand.advance(span * 2);
  hear(held).await;

  let ended = answer(waiting).await;

  assert_eq!((ended.state.as_str(), ended.text.as_deref()), ("done", Some("a.wav")));
}

#[tokio::test]
async fn closing_a_call_that_waits_ends_its_transcription_running_or_waiting() {
  let mut stand = stand(|clocks| clocks).await;
  let address = stand.listen().await;
  let first = waiting_call(&address, "a.wav");
  let held = stand.hearing("a.wav").await;
  let next = stand.take_in("b.wav").await;
  let (running, queued) = (next - 1, next + 1);
  let second = waiting_call(&address, "c.wav");

  stand.taken_in(queued).await;
  close(second).await;
  stand.ended(queued, "failed").await;
  assert_eq!(stand.state(running).await, "running");

  close(first).await;
  killed(held).await;
  stand.ended(running, "failed").await;

  // The next one runs, and the closed one that waited is never heard.
  hear(stand.hearing("b.wav").await).await;
  stand.ended(next, "done").await;
}

#[tokio::test]
async fn a_service_asked_to_stop_ends_the_calls_that_wait() {
  let stand = stand(|clocks| clocks).await;
  let address = stand.listen().await;
  let first = waiting_call(&address, "a.wav");
  let held = stand.hearing("a.wav").await;
  let second = waiting_call(&address, "b.wav");

  // A store made for this test numbers its rows from one.
  stand.taken_in(2).await;

  let unwaited = stand.take_in("c.wav").await;

  stand.service.stop();
  assert_eq!(answer(first).await.state, "failed");
  assert_eq!(answer(second).await.state, "failed");
  killed(held).await;

  // The one taken in without waiting fails as well.
  let failed = async {
    while stand.state(unwaited).await != "failed" {
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
  };

  tokio::time::timeout(BROKEN, failed).await.expect("it fails");
}

#[tokio::test]
async fn a_service_starting_fails_what_an_earlier_one_left_unended() {
  let mut stand = stand(|clocks| clocks).await;
  let mut ids = Vec::new();

  for state in ["waiting", "running", "done"] {
    let id = transcriptions::insert(&stand.db, "ko", 0).await.expect("the row is written");

    transcriptions::set_state(&stand.db, id, state, None).await.expect("its state is set");
    ids.push(id);
  }

  let failed = fail_left_transcriptions(&stand.context, &stand.service).await.expect("the store reads");

  assert_eq!(failed, 2);
  stand.ended(ids[0], "failed").await;
  stand.ended(ids[1], "failed").await;
  assert_eq!(stand.state(ids[2]).await, "done");
}
