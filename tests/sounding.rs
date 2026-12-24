//! A line heard while it is made: its first sound is told as `synthesis.sounding` and `briefing.sounding` and kept with
//! when it stood and what each stage took, the growing sound is read from its start to its end, and a line that is
//! broken off or stopped cuts every read of it (`docs/boundary-api.md`, 「Syntheses」, 「Briefings」).

use std::io;
use std::net::SocketAddr;
use std::sync::Mutex;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use bmo_voice::context::Clocks;
use bmo_voice::http::Served;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tower::ServiceExt;

use super::briefings::{SPOKEN, TOKEN, call, ended};
use super::scratch::Scratch;
use super::speech_road::{NAMED, engine, sound};
use bmo_voice::wire::Event;

type Piece = io::Result<Vec<u8>>;

/// A stand-in speech API whose one answer is the pieces the test sends it, with a timing header on it.
struct Pieces(Mutex<Option<mpsc::UnboundedReceiver<Piece>>>);

async fn speech(State(pieces): State<std::sync::Arc<Pieces>>, Json(_): Json<Value>) -> Response {
  let receiver = pieces.0.lock().unwrap().take().expect("the API is asked once");
  let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
    receiver.recv().await.map(|piece| (piece, receiver))
  });

  Response::builder()
    .header("content-type", "audio/ogg")
    .header(
      "speech-timing",
      json!({ "queueMs": 4, "readMs": 300, "convertMs": 90, "firstMs": 420, "device": "card", "cardWaitMs": 12,
              "nodeMs": 450, "node": "node-a" })
      .to_string(),
    )
    .body(Body::from_stream(stream))
    .expect("an answer")
}

async fn api() -> (mpsc::UnboundedSender<Piece>, SocketAddr) {
  let (sender, receiver) = mpsc::unbounded_channel();
  let router = Router::new()
    .route("/v1/audio/speech", post(speech))
    .with_state(std::sync::Arc::new(Pieces(Mutex::new(Some(receiver)))));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  (sender, at)
}

// The sound's two Ogg pages: the header, and the page that ends the stream.
fn pages() -> (Vec<u8>, Vec<u8>) {
  let whole = sound();
  let second = whole[4..].windows(4).position(|window| window == b"OggS").expect("a second page") + 4;

  (whole[..second].to_vec(), whole[second..].to_vec())
}

// Ends once an event of `kind` is heard.
pub(crate) async fn heard(events: &mut broadcast::Receiver<Event>, kind: &str) -> Event {
  loop {
    let event = events.recv().await.expect("the event log is open");

    if event.kind == kind {
      return event;
    }
  }
}

fn sound_request(path: &str) -> Request<Body> {
  Request::builder()
    .uri(path)
    .header("authorization", format!("Bearer {TOKEN}"))
    .body(Body::empty())
    .expect("a request")
}

async fn started(
  engine: &Router,
  path: String,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, axum::Error>> + use<> {
  let answer = engine.clone().oneshot(sound_request(&path)).await.expect("an answer");

  assert_eq!(answer.status(), StatusCode::OK, "{path}");

  answer.into_body().into_data_stream().map(|piece| piece.map(|bytes| bytes.to_vec()))
}

#[tokio::test]
async fn a_line_is_told_sounding_at_its_first_sound_and_its_sound_is_read_while_it_grows() {
  let scratch = Scratch::new().await;
  let (pieces, at) = api().await;
  let (served, engine): (Served, Router) = engine(&scratch, at, NAMED, Clocks::default()).await;
  let mut events = served.events.listen();
  let (first, rest) = pages();
  let (status, briefing) = call(
    &engine,
    "POST",
    "/briefings",
    Some(
      json!({ "voiceName": "voice-api", "text": "The backup finished.", "spoken": SPOKEN, "language": "ko",
                 "chatId": -500, "kind": "summary" }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");

  let id = briefing["id"].as_i64().expect("an id");
  let synthesis = briefing["synthesisId"].as_i64().expect("a synthesis");

  pieces.send(Ok(first.clone())).expect("the API is listening");

  let sounding = heard(&mut events, "synthesis.sounding").await;
  let told = heard(&mut events, "briefing.sounding").await;

  assert_eq!(sounding.data["id"], synthesis);
  assert_eq!(told.data["id"], id);
  assert!(sounding.id < told.id);
  assert!(told.data["soundAt"].is_i64(), "{}", told.data);
  assert_eq!(told.data["state"], "speaking");
  assert_eq!(sounding.data["soundAt"], told.data["soundAt"]);
  assert_eq!(sounding.data["timings"]["device"], "card", "{}", sounding.data);
  assert_eq!(sounding.data["timings"]["cardWaitMs"], 12);
  assert_eq!(sounding.data["timings"]["convertMs"], 90);
  assert_eq!(sounding.data["timings"]["node"], "node-a");
  assert!(sounding.data["timings"]["askedMs"].is_i64(), "{}", sounding.data);

  let mut growing = started(&engine, format!("/syntheses/{synthesis}/sound")).await.boxed();
  let mut by_briefing = started(&engine, format!("/briefings/{id}/sound")).await.boxed();

  assert_eq!(growing.next().await.expect("the first sound").expect("bytes"), first);
  assert_eq!(by_briefing.next().await.expect("the first sound").expect("bytes"), first);

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{synthesis}"), None).await;

  assert_eq!(read["state"], "speaking", "{read}");
  assert_eq!(read["soundAt"], sounding.data["soundAt"]);
  assert_eq!(read["timings"]["firstMs"], 420);

  pieces.send(Ok(rest.clone())).expect("the API is listening");
  drop(pieces);

  assert_eq!(growing.next().await.expect("the rest").expect("bytes"), rest);
  assert!(growing.next().await.is_none(), "the sound ends where it ends");
  assert_eq!(by_briefing.next().await.expect("the rest").expect("bytes"), rest);
  assert!(by_briefing.next().await.is_none());

  let over = ended(&engine, id).await;

  assert_eq!((&over["state"], &over["soundAt"]), (&json!("done"), &told.data["soundAt"]), "{over}");

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{synthesis}"), None).await;

  assert_eq!(read["timings"]["firstMs"], 420, "{read}");

  let mut whole = Vec::new();

  whole.extend_from_slice(&first);
  whole.extend_from_slice(&rest);

  let after = engine
    .clone()
    .oneshot(sound_request(&format!("/syntheses/{synthesis}/sound")))
    .await
    .expect("an answer");

  assert_eq!(axum::body::to_bytes(after.into_body(), 1 << 20).await.expect("a body").as_ref(), whole);
}

#[tokio::test]
async fn a_sound_broken_off_after_its_first_cuts_the_read_fails_the_line_and_keeps_no_file() {
  let scratch = Scratch::new().await;
  let (pieces, at) = api().await;
  let (served, engine) = engine(&scratch, at, NAMED, Clocks::default()).await;
  let mut events = served.events.listen();
  let (first, _) = pages();
  let (_, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-api", "text": "A line.", "spoken": SPOKEN, "language": "ko" })),
  )
  .await;
  let synthesis = made["id"].as_i64().expect("an id");

  pieces.send(Ok(first.clone())).expect("the API is listening");
  heard(&mut events, "synthesis.sounding").await;

  let mut growing = started(&engine, format!("/syntheses/{synthesis}/sound")).await.boxed();

  assert_eq!(growing.next().await.expect("the first sound").expect("bytes"), first);

  pieces.send(Err(io::Error::other("the API broke"))).expect("the API is listening");

  assert!(growing.next().await.expect("the cut").is_err(), "a sound cut short reads as cut");

  let over = heard(&mut events, "synthesis.ended").await;

  assert_eq!(over.data["state"], "failed", "{}", over.data);
  assert!(
    over.data["failure"].as_str().is_some_and(|why| why.contains("broke off")),
    "{}",
    over.data
  );
  assert!(
    !served
      .context
      .settings
      .voice_folder()
      .join("syntheses")
      .join(format!("{synthesis}.ogg"))
      .exists(),
    "the file of a sound that did not end is removed"
  );

  let (status, _) = call(&engine, "GET", &format!("/syntheses/{synthesis}/sound"), None).await;

  assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_stop_cuts_the_read_of_a_sound_still_being_made() {
  let scratch = Scratch::new().await;
  let (pieces, at) = api().await;
  let (served, engine) = engine(&scratch, at, NAMED, Clocks::default()).await;
  let mut events = served.events.listen();
  let (first, _) = pages();
  let (_, briefing) = call(
    &engine,
    "POST",
    "/briefings",
    Some(json!({ "voiceName": "voice-api", "text": "A line.", "spoken": SPOKEN, "language": "ko",
                 "chatId": -500, "kind": "summary" })),
  )
  .await;
  let id = briefing["id"].as_i64().expect("an id");

  pieces.send(Ok(first.clone())).expect("the API is listening");
  heard(&mut events, "briefing.sounding").await;

  let mut growing = started(&engine, format!("/briefings/{id}/sound")).await.boxed();

  assert_eq!(growing.next().await.expect("the first sound").expect("bytes"), first);

  let (status, stopped) = call(&engine, "POST", "/briefings/stop", Some(json!({ "chatId": -500 }))).await;

  assert_eq!(status, StatusCode::OK, "{stopped}");
  assert!(growing.next().await.expect("the cut").is_err(), "a stopped line's sound is cut");
  assert!(
    !served
      .context
      .settings
      .voice_folder()
      .join("syntheses")
      .join(format!("{}.ogg", briefing["synthesisId"]))
      .exists()
  );
}
