//! The transcriptions' turn and clocks (`docs/boundary-api.md`, 「Transcriptions」): one runs at a time in the order
//! taken in, one past its clock fails and the next runs, and one its caller stops reading fails, waiting or running.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use bmo_voice::context::Clocks;
use bmo_voice::events::TRANSCRIPTION_ENDED;
use bmo_voice::http::router;
use bmo_voice::store::transcriptions;
use bmo_voice::wire::Event;
use sea_orm::DatabaseConnection;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::Receiver;

use super::briefings::{call, served_with};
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
