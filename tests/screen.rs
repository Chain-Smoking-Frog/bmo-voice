//! A screen's calls (`docs/boundary-api.md`, 「A screen's calls」), over a stand-in receiver: a person is told the
//! briefings of the rooms they read alone, by the event stream, the page of events, a briefing's read and its sound.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Path;
use axum::http::{Request, StatusCode};
use axum::response::Json;
use axum::routing::get;
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::settings::Unit;
use bmo_voice::units::Units;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::{SPOKEN, TOKEN, served_with};
use super::scratch::Scratch;

/// The person the screen is for.
const PERSON: i64 = 7;
/// A room the person is a member of, one that has become another's private room, one their identity reaches, and one
/// they are not in.
const JOINED: i64 = -500;
const OTHERS_PRIVATE: i64 = -501;
const LINKED: i64 = -502;
const STRANGE: i64 = -600;

async fn receiver() -> String {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));
  let rooms = Router::new()
    .route(
      "/accounts/{account}/rooms",
      get(|Path(account): Path<i64>| async move {
        Json(json!({ "rooms": if account == PERSON { vec![JOINED, OTHERS_PRIVATE] } else { vec![] } }))
      }),
    )
    .route(
      "/accounts/{account}/linked-rooms",
      get(|Path(account): Path<i64>| async move {
        Json(json!({ "rooms": if account == PERSON { vec![LINKED] } else { vec![] } }))
      }),
    )
    .route(
      "/rooms/{room}",
      get(|Path(room): Path<i64>| async move {
        let private_of = (room == OTHERS_PRIVATE).then_some(9);

        Json(json!({ "id": room, "privateOf": private_of, "sealed": false }))
      }),
    );

  tokio::spawn(async move { axum::serve(listener, rooms).await });
  address
}

async fn engine(scratch: &Scratch, receiver: Option<String>) -> Router {
  let served = served_with(scratch, None, None, Clocks::default()).await;
  let mut settings = served.context.settings.clone();
  settings.units.receiver = receiver.map(|address| Unit {
    address,
    token_file: None,
  });
  let context = Context {
    units: Units::new(&settings).expect("the units are named"),
    settings,
    db: served.context.db.clone(),
    waits: Default::default(),
    reads: Default::default(),
    transcription_reads: Default::default(),
    transcribing: Default::default(),
    clocks: Clocks::default(),
    stops: Default::default(),
    cards: Default::default(),
    sounds: Default::default(),
    turns: Default::default(),
    ears: Default::default(),
    trackers: Default::default(),
    speakers: Default::default(),
    services: Default::default(),
  };

  router(Served {
    context: Arc::new(context),
    ..served
  })
}

async fn send(
  engine: &Router,
  method: &str,
  path: &str,
  role: Option<&str>,
  body: Value,
) -> axum::response::Response {
  let mut request = Request::builder()
    .method(method)
    .uri(path)
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("content-type", "application/json");

  if let Some(role) = role {
    request = request.header("owner-key", PERSON.to_string()).header("owner-role", role);
  }

  if !path.ends_with("stream") {
    request = request.header("accept", "application/json");
  }

  let request = request.body(Body::from(body.to_string())).expect("a request");

  engine.clone().oneshot(request).await.expect("an answer")
}

async fn read(engine: &Router, path: &str, role: &str) -> (StatusCode, Value) {
  let answer = send(engine, "GET", path, Some(role), json!({})).await;
  let status = answer.status();
  let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

// The rooms named by the events a stream replays, read until it falls quiet.
async fn streamed(engine: &Router) -> Vec<i64> {
  let answer = send(engine, "GET", "/events?after=0&unused=stream", Some("administrator"), json!({})).await;

  assert_eq!(answer.status(), StatusCode::OK);

  let mut body = answer.into_body().into_data_stream();
  let mut text = String::new();

  while let Ok(Some(Ok(chunk))) = tokio::time::timeout(Duration::from_millis(500), body.next()).await {
    text.push_str(&String::from_utf8_lossy(&chunk));
  }

  text
    .lines()
    .filter_map(|line| line.strip_prefix("data: "))
    .filter_map(|data| serde_json::from_str::<Value>(data).ok())
    .filter_map(|event| event["data"]["chatId"].as_i64())
    .collect()
}

#[tokio::test]
async fn a_screen_is_told_nothing_of_a_room_its_person_does_not_read() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch, Some(receiver().await)).await;
  let mut ids = std::collections::BTreeMap::new();

  for room in [JOINED, OTHERS_PRIVATE, LINKED, STRANGE] {
    let line = json!({ "voiceName": "voice-b", "text": "Done.", "spoken": SPOKEN, "language": "ko",
      "chatId": room, "kind": "summary" });
    let answer = send(&engine, "POST", "/briefings", None, line).await;
    let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");
    let briefing: Value = serde_json::from_slice(&bytes).expect("a briefing");

    ids.insert(room, briefing["id"].as_i64().expect("an id"));
  }

  for (room, id) in &ids {
    let readable = [JOINED, LINKED].contains(room);
    let (status, _) = read(&engine, &format!("/briefings/{id}"), "member").await;

    assert_eq!(status == StatusCode::OK, readable, "room {room}: {status}");

    let (status, body) = read(&engine, &format!("/briefings/{id}/sound"), "member").await;
    let refused_unread = status == StatusCode::NOT_FOUND
      && body["error"].as_str().is_some_and(|why| why.starts_with("there is no briefing"));

    assert_eq!(refused_unread, !readable, "room {room}: {status} {body}");
  }

  let (status, page) = read(&engine, "/events?after=0&limit=100", "administrator").await;

  assert_eq!(status, StatusCode::OK, "{page}");

  let mut told: Vec<i64> = page["items"]
    .as_array()
    .expect("items")
    .iter()
    .map(|event| event["data"]["chatId"].as_i64().expect("a briefing's room"))
    .collect();
  told.sort_unstable();
  told.dedup();

  assert_eq!(told, [LINKED, JOINED]);

  let mut told = streamed(&engine).await;
  told.sort_unstable();
  told.dedup();

  assert_eq!(told, [LINKED, JOINED]);

  let (_, listed) = read(&engine, "/briefings", "member").await;

  assert_eq!(listed["items"].as_array().expect("items").len(), 2, "{listed}");
}

#[tokio::test]
async fn a_screen_reaches_its_own_routes_alone_and_nothing_without_a_receiver() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch, None).await;
  let refused = [
    ("GET", "/events", "member"),
    ("GET", "/hearing-corrections", "member"),
    ("POST", "/briefings", "administrator"),
    ("POST", "/briefings/stop", "administrator"),
    ("GET", "/voices", "administrator"),
    ("DELETE", "/accounts/7", "member"),
    ("GET", "/org-units/3/removal", "member"),
    ("DELETE", "/org-units/3", "member"),
  ];

  for (method, path, role) in refused {
    let answer = send(&engine, method, path, Some(role), json!({})).await;

    assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{method} {path} as {role}");
  }

  let line = json!({ "voiceName": "voice-b", "text": "Done.", "spoken": SPOKEN, "language": "ko",
    "chatId": JOINED, "kind": "summary" });

  send(&engine, "POST", "/briefings", None, line).await;

  let (status, _) = read(&engine, "/briefings", "member").await;

  assert_eq!(status, StatusCode::BAD_GATEWAY, "rooms that cannot be judged are not listed");

  let (_, page) = read(&engine, "/events?after=0", "administrator").await;

  assert_eq!(page["items"].as_array().expect("items").len(), 0, "{page}");
}

#[tokio::test]
async fn an_administrator_s_screen_counts_and_removes_an_account_and_a_unit() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch, None).await;

  for (method, path) in [
    ("GET", "/accounts/7/removal"),
    ("DELETE", "/accounts/7"),
    ("GET", "/org-units/3/removal?company=1"),
    ("DELETE", "/org-units/3?company=1"),
  ] {
    let answer = send(&engine, method, path, Some("administrator"), json!({})).await;

    assert_eq!(answer.status(), StatusCode::OK, "{method} {path}");
  }
}
