//! The clocks that end a synthesis and what a synthesis waits on (`docs/boundary-api.md`, 「Its states」, 「What it
//! waits on」, 「The clocks」): one whose caller stops reading it fails as its caller gone, naming its speech API
//! while it speaks; the line of a synthesis's end names where it stood; and a synthesis not ended is answered in the
//! state its wait makes it. The clocks are counted on a clock the test moves by hand, so none waits on the real one:
//! a clock runs out as the test moves it past its span, never before.

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use bmo_voice::context::{Clock, Clocks, Wait, Waits};
use bmo_voice::http::router;
use bmo_voice::store;
use bmo_voice::store::syntheses::Taken;
use bmo_voice::wire::{SynthesisState, WaitOn};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;

use super::briefings::{SPOKEN, call, left_line, served_with};
use super::scratch::Scratch;

const LONG: Duration = Duration::from_secs(600);
const IN_USE: &str = "Every card of voice is in use: song.";

/// A clock that stands still until the test moves it.
#[derive(Debug)]
pub(crate) struct HandClock {
  start: Instant,
  moved: watch::Sender<Duration>,
}

impl HandClock {
  pub(crate) fn new() -> Arc<Self> {
    Arc::new(Self {
      start: Instant::now(),
      moved: watch::Sender::new(Duration::ZERO),
    })
  }

  /// The clock moved on by `by`, waking every wait it reaches.
  pub(crate) fn advance(&self, by: Duration) {
    self.moved.send_modify(|moved| *moved += by);
  }
}

impl Clock for HandClock {
  fn now(&self) -> Instant {
    self.start + *self.moved.borrow()
  }

  fn sleep_until(&self, due: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    let start = self.start;
    let mut moved = self.moved.subscribe();

    Box::pin(async move {
      loop {
        let now = start + *moved.borrow_and_update();

        if now >= due {
          return;
        }

        if moved.changed().await.is_err() {
          std::future::pending::<()>().await;
        }
      }
    })
  }
}

/// Every clock that ends a synthesis long, counted on `hand`.
pub(crate) fn long_on(hand: &Arc<HandClock>) -> Clocks {
  Clocks {
    caller_gone: LONG,
    node_service: LONG,
    node_answer: LONG,
    node_still: LONG,
    speech_answer: LONG,
    spoken: Clocks::default().spoken,
    clock: Arc::clone(hand) as Arc<dyn Clock>,
  }
}

// One command's run as the hub streams it: its standard output, then its exit.
pub(crate) fn ran(stdout: &str) -> String {
  use base64::Engine;

  let chunk = base64::engine::general_purpose::STANDARD.encode(stdout);

  format!(
    "event: stdout\ndata: {}\n\nevent: exit\ndata: {}\n\n",
    json!({ "chunk": { "base64": chunk } }),
    json!({ "code": 0 })
  )
}

/// A stand-in node service: every node is a hub node, reached through the hub at `hub` with the token in `token_file`.
pub(crate) async fn hub_nodes(hub: SocketAddr, token_file: std::path::PathBuf) -> SocketAddr {
  use axum::extract::{Path, State};
  use axum::routing::get;

  let router = axum::Router::new()
    .route(
      "/nodes/{name}/target",
      get(
        |State((hub, token_file)): State<(SocketAddr, String)>, Path(name): Path<String>| async move {
          axum::Json(
            json!({ "nodeName": name, "kind": "hub", "role": "voice", "hubAddress": format!("http://{hub}"),
          "hubTokenFile": token_file, "agentName": name }),
          )
        },
      ),
    )
    .with_state((hub, token_file.to_string_lossy().into_owned()));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

#[tokio::test]
async fn a_synthesis_whose_caller_stops_reading_it_fails_as_its_caller_gone() {
  let scratch = Scratch::new().await;
  let hand = HandClock::new();
  let clocks = Clocks {
    caller_gone: Duration::from_millis(300),
    ..long_on(&hand)
  };
  let served = served_with(&scratch, None, None, clocks).await;
  let db = served.context.db.clone();
  let engine = router(served);
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-b", "text": "A short line.", "spoken": SPOKEN, "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");

  // Taken in, it already names its wait: the speech API its voice names.
  assert_eq!((&made["state"], &made["wait"]["on"]), (&json!("speaking"), &json!("speech")), "{made}");

  // Its caller goes and its clock runs out: the store is looked at, which reads nothing for the caller.
  hand.advance(Duration::from_millis(300));

  let mut row = None;

  for _ in 0..400 {
    row = store::syntheses::get(&db, id).await.expect("the store answers");

    if row.as_ref().is_some_and(|row| row.state == SynthesisState::Failed) {
      break;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  let row = row.expect("the synthesis stands");

  assert_eq!(row.state, SynthesisState::Failed);
  assert_eq!(row.failure.as_deref(), Some("its caller has gone, not having read it for 0.3 s"));

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{id}"), None).await;

  assert_eq!(
    (&read["wait"], &read["waitingOn"]),
    (&Value::Null, &Value::Null),
    "an ended synthesis waits on nothing"
  );
}

#[test]
fn the_end_of_a_waiting_synthesis_names_where_it_stood_and_nothing_once_it_waits_on_nothing() {
  let waits = Waits::default();
  let on_card = Wait {
    on: WaitOn::Demand,
    node: None,
    demand: None,
    said: IN_USE.to_owned(),
  };
  let on_node = Wait {
    on: WaitOn::Node,
    node: Some("node-a".to_owned()),
    demand: Some(100),
    said: "node-a: loads the voice".to_owned(),
  };

  waits.set(7, on_card);
  assert_eq!(waits.stood(7).as_deref(), Some("waiting for its card"));

  waits.set(7, on_node);
  assert_eq!(waits.stood(7).as_deref(), Some("on node-a (demand 100)"));

  waits.clear(7);
  assert_eq!(waits.stood(7), None);
}

#[tokio::test]
async fn a_synthesis_is_answered_in_the_state_its_wait_makes_it_and_with_no_wait_once_ended() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, long_on(&HandClock::new())).await;
  let context = Arc::clone(&served.context);
  let engine = router(served);

  // A row no process speaks, so the wait set here is the only one it holds, and its stored state stays `waiting`.
  let Taken::New(id) = store::syntheses::insert(&context.db, &left_line("voice-b", "A short line.", "en"))
    .await
    .expect("the store answers")
  else {
    panic!("a new synthesis is taken in");
  };

  context.waits.set(
    id,
    Wait {
      on: WaitOn::Node,
      node: Some("node-a".to_owned()),
      demand: Some(100),
      said: "node-a: loads the voice".to_owned(),
    },
  );

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{id}"), None).await;

  assert_eq!((&read["state"], &read["wait"]["on"]), (&json!("speaking"), &json!("node")), "{read}");

  // Ended while its wait is still held: the end stands and nothing is waited on.
  store::syntheses::fail(&context.db, id, "it ended").await.expect("the store answers");

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{id}"), None).await;

  assert_eq!((&read["state"], &read["wait"]), (&json!("failed"), &Value::Null), "{read}");
}
