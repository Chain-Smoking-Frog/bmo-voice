//! A call under a unit's own key (`docs/boundary-api.md`, 「Who calls」): the account service's word on the key and
//! what the voice's own design (`relations.toml`) gives its unit, over a stand-in account service. The service's
//! token stands as it did, asking nobody.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::Json;
use axum::routing::post;
use bmo_voice::context::{Clocks, Context};
use bmo_voice::declared::lines;
use bmo_voice::http::{Served, router};
use bmo_voice::settings::Settings;
use bmo_voice::units::Units;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::{TOKEN, served_with};
use super::scratch::Scratch;
use super::support::keep_key;

/// What the stand-in heard: each check's `Caller-Key` and body.
#[derive(Default)]
struct Stand {
  heard: Mutex<Vec<(String, Value)>>,
  down: Mutex<bool>,
}

/// Whether the unit holds the relation: the voice's own lines, and the acting for people the test gives
/// `service:acting` and `service:research`.
fn holds(unit: &str, relation: &str, object: &str) -> bool {
  let subject = format!("service:{unit}");

  if relation == "act_for" && ["acting", "research"].contains(&unit) {
    return object.starts_with("voice/user:");
  }
  // A line on a whole kind covers each of its objects.
  let kind = object.rsplit_once(':').map(|(kind, _)| format!("{kind}:*")).unwrap_or_default();

  lines().expect("relations.toml reads").iter().any(|line| {
    line.subject == subject
      && (line.object == object || line.object == kind)
      && (line.relation == relation || (line.relation == "editor" && relation == "viewer"))
  })
}

async fn check(
  State(stand): State<Arc<Stand>>,
  headers: HeaderMap,
  Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
  let caller_key = headers
    .get("caller-key")
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
    .to_owned();
  stand.heard.lock().expect("the ledger").push((caller_key, body.clone()));

  if *stand.down.lock().expect("down") {
    return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
  }

  let text = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
  let answer = match text("key").strip_prefix("key-") {
    Some(unit) => json!({ "caller": unit, "holds": holds(unit, &text("relation"), &text("object")) }),
    None => json!({ "caller": null, "holds": false }),
  };

  (StatusCode::OK, Json(answer))
}

/// The engine's routes over a store of the test's own, its account service the stand-in.
async fn engine(scratch: &Scratch) -> (Router, Arc<Stand>) {
  let stand = Arc::new(Stand::default());
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));
  let accounts = Router::new().route("/callers/check", post(check)).with_state(stand.clone());
  tokio::spawn(async move { axum::serve(listener, accounts).await });

  let served = served_with(scratch, None, None, Clocks::default()).await;
  let mut settings: Settings = served.context.settings.clone();
  settings.units.web.address = address;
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
  let served = Served {
    context: Arc::new(context),
    ..served
  };

  (router(served), stand)
}

async fn ask(
  engine: &Router,
  method: &str,
  path: &str,
  bearer: &str,
  owner: Option<&str>,
) -> (StatusCode, Value) {
  let mut request = Request::builder()
    .method(method)
    .uri(path)
    .header("authorization", format!("Bearer {bearer}"))
    .header("accept", "application/json")
    .header("content-type", "application/json");

  if let Some(owner) = owner {
    request = request.header("owner-key", owner);
  }

  let request = request.body(Body::from("{}")).expect("a request");
  let answer = engine.clone().oneshot(request).await.expect("an answer");
  let status = answer.status();
  let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Whether the call passed the door, whatever its route then made of an empty body.
async fn passes(engine: &Router, method: &str, path: &str, unit: &str) -> bool {
  let (status, body) = ask(engine, method, path, &format!("key-{unit}"), None).await;

  match status {
    StatusCode::FORBIDDEN => {
      assert_eq!(body["code"], "forbidden", "{unit} {method} {path}: {body}");
      false
    }
    status => {
      assert_ne!(status, StatusCode::UNAUTHORIZED, "{unit} {method} {path}: {body}");
      true
    }
  }
}

#[tokio::test]
async fn each_unit_reaches_the_routes_its_lines_name_and_no_other() {
  let scratch = Scratch::new().await;
  keep_key(&scratch.root, "voice", "key-voice");
  let (engine, stand) = engine(&scratch).await;
  let table: [(&str, &str, &[&str]); 32] = [
    ("GET", "/voices", &["agency", "research"]),
    ("POST", "/syntheses", &["agency", "research"]),
    ("POST", "/briefings", &["receiver"]),
    ("GET", "/briefings", &["receiver", "web", "face"]),
    ("POST", "/transcriptions", &[]),
    ("POST", "/hearings", &["receiver"]),
    ("POST", "/speech-streams", &["web"]),
    ("GET", "/hearing-streams", &["web"]),
    ("POST", "/voiceprints/x/learnings", &["receiver"]),
    ("GET", "/voiceprints/x", &["receiver"]),
    ("DELETE", "/voiceprints/x", &["receiver"]),
    ("POST", "/encodings", &[]),
    ("POST", "/script-readings", &[]),
    ("POST", "/spoken-conversions", &["agency", "receiver"]),
    ("GET", "/voice-names", &["agency"]),
    ("PUT", "/voice-names/x", &["agency"]),
    ("GET", "/hearing-corrections", &["agency", "receiver", "web"]),
    ("PUT", "/hearing-corrections/x", &["agency", "receiver", "web"]),
    ("DELETE", "/hearing-corrections/x", &["agency", "receiver", "web"]),
    ("GET", "/voice-servers", &["agency"]),
    ("GET", "/health", &["testbed"]),
    ("GET", "/speech-providers", &["web"]),
    ("GET", "/speech-services", &["web"]),
    ("POST", "/speech-services", &["web"]),
    ("PATCH", "/speech-services/1", &["web"]),
    ("DELETE", "/speech-services/1", &["web"]),
    ("POST", "/speech-services/tests", &["web"]),
    ("GET", "/accounts/7/removal", &["web"]),
    ("DELETE", "/accounts/7", &["web"]),
    ("GET", "/org-units/3/removal", &["web"]),
    ("DELETE", "/org-units/3", &["web"]),
    ("POST", "/speech-providers", &[]),
  ];
  let units = ["agency", "receiver", "web", "face", "research", "testbed", "other"];

  for (method, path, allowed) in table {
    for unit in units {
      assert_eq!(
        passes(&engine, method, path, unit).await,
        allowed.contains(&unit),
        "{unit} {method} {path}"
      );
    }
  }
  // The events a console and the face hear, and a path no route answers.
  assert!(
    passes(&engine, "GET", "/events", "web").await && passes(&engine, "GET", "/events", "face").await
  );
  assert!(!passes(&engine, "GET", "/events", "receiver").await);
  assert!(!passes(&engine, "GET", "/nothing", "agency").await);
  assert!(stand.heard.lock().expect("the ledger").iter().all(|(key, _)| key == "key-voice"));
}

#[tokio::test]
async fn a_key_naming_a_person_holds_both_the_route_and_the_acting_for_them() {
  let scratch = Scratch::new().await;
  let (engine, stand) = engine(&scratch).await;
  let asked = async |unit: &str, owner: &str| {
    ask(&engine, "GET", "/voices", &format!("key-{unit}"), Some(owner)).await.0
  };

  assert_eq!(asked("research", "7").await, StatusCode::OK);
  // The console's relay names the reader on a briefing it hands on.
  assert_eq!(ask(&engine, "GET", "/briefings", "key-web", Some("7")).await.0, StatusCode::OK);
  // The receiver names who spoke.
  let heard = ask(&engine, "GET", "/voiceprints/x", "key-receiver", Some("7")).await.0;
  assert_ne!(heard, StatusCode::FORBIDDEN);
  // Acting for the person with no line on the route, and the line with no acting for them.
  assert_eq!(asked("acting", "7").await, StatusCode::FORBIDDEN);
  assert_eq!(asked("agency", "7").await, StatusCode::FORBIDDEN);
  assert_eq!(asked("research", "someone").await, StatusCode::FORBIDDEN);
  assert!(
    stand
      .heard
      .lock()
      .expect("the ledger")
      .iter()
      .all(|(_, body)| body.get("for").is_none())
  );
}

#[tokio::test]
async fn the_service_token_asks_nobody_and_an_unknown_key_or_a_silent_account_service_lets_nothing_in() {
  let scratch = Scratch::new().await;
  let (engine, stand) = engine(&scratch).await;

  assert_eq!(ask(&engine, "GET", "/voices", TOKEN, None).await.0, StatusCode::OK);
  assert!(stand.heard.lock().expect("the ledger").is_empty());
  assert_eq!(ask(&engine, "GET", "/voices", "a-wrong-token", None).await.0, StatusCode::FORBIDDEN);
  assert_eq!(ask(&engine, "GET", "/voices", "", None).await.0, StatusCode::UNAUTHORIZED);

  *stand.down.lock().expect("down") = true;
  let (status, refused) = ask(&engine, "GET", "/voices", "key-agency", None).await;

  assert_eq!(
    (status, refused["code"].as_str()),
    (StatusCode::BAD_GATEWAY, Some("access-unchecked")),
    "{refused}"
  );
}
