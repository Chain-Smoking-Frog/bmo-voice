//! The speech services a person or the platform registers (`docs/boundary-api.md`, 「Speech services」): who sees,
//! changes and uses which, over a stand-in account service that keeps the members written to it, and where a
//! registered service may be called.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode};
use axum::response::Json;
use axum::routing::{post, put};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::speech::services::address::{Clients, checked, public};
use bmo_voice::speech::services::{Call, Failed, Form, Provider, Services};
use bmo_voice::units::Units;
use bmo_voice::wire::SpeechKind;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::{TOKEN, served_with};
use super::scratch::Scratch;

/// A provider with a form of both kinds that takes an address, and one that only hears.
#[derive(Debug)]
struct Stand;

const FORMS: &[Form] = &[
  Form {
    key: "both",
    name: "Both",
    offers: &[(SpeechKind::Hearing, Some("model-h")), (SpeechKind::Speech, None)],
    address: None,
    key_needed: false,
  },
  Form {
    key: "ears",
    name: "Ears",
    offers: &[(SpeechKind::Hearing, Some("model-h"))],
    address: Some("https://api.example.com"),
    key_needed: true,
  },
];

impl Provider for Stand {
  fn forms(&self) -> &'static [Form] {
    FORMS
  }

  /// Hears the model and the key it was called with.
  fn hear<'a>(
    &'a self,
    call: Call<'a>,
    _sound: Vec<u8>,
    _language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<String, Failed>> {
    Box::pin(async move { Ok(format!("{} {}", call.model, call.key.unwrap_or("no key"))) })
  }
}

/// The members the stand-in account service keeps, as `(subject, object)`, and whether it has stopped answering.
#[derive(Default)]
struct Accounts {
  members: Mutex<BTreeSet<(String, String)>>,
  down: Mutex<bool>,
}

type Answer = Result<Json<Value>, StatusCode>;

fn kept(accounts: &Accounts) -> Result<std::sync::MutexGuard<'_, BTreeSet<(String, String)>>, StatusCode> {
  if *accounts.down.lock().expect("down") {
    return Err(StatusCode::SERVICE_UNAVAILABLE);
  }

  Ok(accounts.members.lock().expect("the members"))
}

fn text(body: &Value, key: &str) -> String {
  body[key].as_str().unwrap_or_default().to_owned()
}

fn pair(body: &Value) -> (String, String) {
  assert_eq!(body["relation"], "member", "{body}");

  (text(body, "subject"), text(body, "object"))
}

async fn write(
  State(accounts): State<Arc<Accounts>>,
  method: Method,
  Json(body): Json<Value>,
) -> Result<StatusCode, StatusCode> {
  let mut members = kept(&accounts)?;

  if body["subject"] == "user:404" {
    return Err(StatusCode::NOT_FOUND);
  }

  if method == Method::PUT {
    members.insert(pair(&body));
  } else {
    members.remove(&pair(&body));
  }

  Ok(StatusCode::NO_CONTENT)
}

async fn check(State(accounts): State<Arc<Accounts>>, Json(body): Json<Value>) -> Answer {
  Ok(Json(json!({ "allowed": kept(&accounts)?.contains(&pair(&body)) })))
}

async fn subjects(State(accounts): State<Arc<Accounts>>, Json(body): Json<Value>) -> Answer {
  let object = text(&body, "object");
  let subjects: Vec<String> = kept(&accounts)?
    .iter()
    .filter(|(_, on)| *on == object)
    .map(|(subject, _)| subject.clone())
    .collect();

  Ok(Json(json!({ "subjects": subjects })))
}

async fn objects(State(accounts): State<Arc<Accounts>>, Json(body): Json<Value>) -> Answer {
  let (subject, prefix) = (text(&body, "subject"), format!("{}:", text(&body, "kind")));
  let objects: Vec<String> = kept(&accounts)?
    .iter()
    .filter(|(who, on)| *who == subject && on.starts_with(&prefix))
    .map(|(_, on)| on.clone())
    .collect();

  Ok(Json(json!({ "every": false, "objects": objects })))
}

/// The engine with the stand-in provider, over the stand-in account service.
pub(crate) struct Engine {
  pub(crate) served: Served,
  pub(crate) routes: Router,
  accounts: Arc<Accounts>,
  pub(crate) context: Arc<Context>,
}

pub(crate) async fn engine(scratch: &Scratch) -> Engine {
  engine_of(scratch, Services::new(vec![Arc::new(Stand)]), Clocks::default()).await
}

// The engine over the stand-in account service, connecting to `services` within `clocks`.
pub(crate) async fn engine_of(scratch: &Scratch, services: Services, clocks: Clocks) -> Engine {
  let accounts = Arc::new(Accounts::default());
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));
  let stand = Router::new()
    .route("/relations", put(write).delete(write))
    .route("/relations/check", post(check))
    .route("/relations/subjects", post(subjects))
    .route("/relations/objects", post(objects))
    .with_state(accounts.clone());
  tokio::spawn(async move { axum::serve(listener, stand).await });

  let served = served_with(scratch, None, None, clocks).await;
  let mut context: Context = (*served.context).clone();

  context.settings.units.web.address = address;
  context.units = Units::new(&context.settings).expect("the units are named");
  context.services = services;

  let context = Arc::new(context);
  let served = Served {
    context: context.clone(),
    ..served
  };

  Engine {
    routes: router(served.clone()),
    served,
    accounts,
    context,
  }
}

impl Engine {
  /// A call under the service's token, naming `person` where one is given.
  pub(crate) async fn ask(
    &self,
    method: &str,
    path: &str,
    person: Option<&str>,
    body: Option<Value>,
  ) -> (StatusCode, Value) {
    let mut request = Request::builder()
      .method(method)
      .uri(path)
      .header("authorization", format!("Bearer {TOKEN}"))
      .header("content-type", "application/json");

    if let Some(person) = person {
      request = request.header("owner-key", person);
    }

    let request = request
      .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
      .expect("a request");
    let answer = self.routes.clone().oneshot(request).await.expect("an answer");
    let status = answer.status();
    let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
  }

  /// A registration made, its id.
  pub(crate) async fn register(&self, person: Option<&str>, body: Value) -> i64 {
    let (status, made) = self.ask("POST", "/speech-services", person, Some(body)).await;

    assert_eq!(status, StatusCode::CREATED, "{made}");

    made["id"].as_i64().expect("an id")
  }

  /// The labels `person` is listed.
  async fn labels(&self, person: Option<&str>) -> Vec<String> {
    let (status, page) = self.ask("GET", "/speech-services", person, None).await;

    assert_eq!(status, StatusCode::OK, "{page}");

    page["items"]
      .as_array()
      .expect("items")
      .iter()
      .map(|item| item["label"].as_str().expect("a label").to_owned())
      .collect()
  }

  fn members(&self) -> Vec<(String, String)> {
    self.accounts.members.lock().expect("the members").iter().cloned().collect()
  }
}

fn hearing(label: &str) -> Value {
  json!({ "kind": "hearing", "provider": "both", "label": label, "address": "https://api.example.com/", "model": "model-h" })
}

fn with(mut body: Value, more: Value) -> Value {
  let fields = more.as_object().expect("an object").clone();

  body.as_object_mut().expect("an object").extend(fields);
  body
}

#[tokio::test]
async fn a_persons_own_is_seen_changed_and_deleted_by_them_alone() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let own = engine.register(Some("7"), hearing("mine")).await;
  let platform = engine.register(None, hearing("ours")).await;
  let path = format!("/speech-services/{own}");

  assert_eq!(engine.labels(Some("7")).await, ["mine"]);
  assert!(engine.labels(Some("8")).await.is_empty());
  assert_eq!(engine.labels(None).await, ["ours"]);

  for person in [Some("8"), None] {
    for (method, body) in [("PATCH", Some(json!({ "label": "taken" }))), ("DELETE", None)] {
      let (status, refused) = engine.ask(method, &path, person, body).await;

      assert_eq!((status, &refused["code"]), (StatusCode::NOT_FOUND, &json!("service-gone")));
    }
  }

  // A person changes nothing of the platform's, and a header that names no account is no platform call.
  let (status, _) = engine.ask("DELETE", &format!("/speech-services/{platform}"), Some("7"), None).await;
  assert_eq!(status, StatusCode::NOT_FOUND);

  for header in ["someone", "0", ""] {
    let (status, refused) = engine.ask("GET", "/speech-services", Some(header), None).await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{header}: {refused}");
  }

  assert_eq!(engine.labels(Some("7")).await, ["mine"]);
  let (status, changed) = engine.ask("PATCH", &path, Some("7"), Some(json!({ "label": "renamed" }))).await;
  assert_eq!(
    (status, &changed["label"], &changed["address"]),
    (StatusCode::OK, &json!("renamed"), &json!("https://api.example.com"))
  );
  assert_eq!(engine.ask("DELETE", &path, Some("7"), None).await.0, StatusCode::NO_CONTENT);
  assert!(engine.labels(Some("7")).await.is_empty());
}

#[tokio::test]
async fn a_platform_service_is_seen_by_those_allowed_alone_until_the_permission_is_taken_back() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let speech = json!({
    "kind": "speech", "provider": "both", "label": "chosen", "address": "http://127.0.0.1:8000",
    "model": "model-s", "voice": "voice-x", "people": ["user:7", "unit:3"],
  });
  let id = engine.register(None, speech).await;
  let path = format!("/speech-services/{id}");
  let object = format!("voice/speech-service:{id}");

  engine.register(None, with(hearing("open"), json!({ "everyone": true }))).await;
  engine.register(None, hearing("nobody's")).await;

  assert_eq!(engine.labels(Some("7")).await, ["chosen", "open"]);
  assert_eq!(engine.labels(Some("8")).await, ["open"]);
  assert!(engine.context.units.web.is_member("user:7", &object).await.expect("an answer"));
  assert!(!engine.context.units.web.is_member("user:8", &object).await.expect("an answer"));

  // A person is told what to pick it by, and nothing of where it stands or who else may use it.
  let (_, page) = engine.ask("GET", "/speech-services?kind=speech", Some("7"), None).await;
  assert_eq!(
    page["items"],
    json!([{
      "id": id, "kind": "speech", "provider": "both", "label": "chosen", "model": "model-s", "mine": false,
      "keyName": format!("voice-service-{id}.key"), "keyHeld": false,
    }])
  );

  let (_, page) = engine.ask("GET", "/speech-services?kind=speech", None, None).await;
  assert_eq!(
    (&page["items"][0]["people"], &page["items"][0]["voice"], &page["items"][0]["everyone"]),
    (&json!(["unit:3", "user:7"]), &json!("voice-x"), &json!(false))
  );

  let (status, changed) = engine.ask("PATCH", &path, None, Some(json!({ "people": ["user:8"] }))).await;
  assert_eq!((status, &changed["people"]), (StatusCode::OK, &json!(["user:8"])));
  assert_eq!(engine.labels(Some("7")).await, ["open"]);
  assert_eq!(engine.labels(Some("8")).await, ["chosen", "open"]);

  let (_, changed) = engine.ask("PATCH", &path, None, Some(json!({ "everyone": true }))).await;
  assert_eq!((&changed["everyone"], &changed["people"]), (&json!(true), &json!([])));
  assert!(engine.members().is_empty());

  engine
    .ask("PATCH", &path, None, Some(json!({ "everyone": false, "people": ["user:9"] })))
    .await;
  assert_eq!(engine.members(), [("user:9".to_owned(), object)]);
  assert_eq!(engine.ask("DELETE", &path, None, None).await.0, StatusCode::NO_CONTENT);
  assert!(engine.members().is_empty());
}

#[tokio::test]
async fn a_silent_account_service_keeps_no_half_made_registration_and_lists_no_shorter_page() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  let kept = engine.register(None, with(hearing("closed"), json!({ "people": ["user:5"] }))).await;
  let path = format!("/speech-services/{kept}");
  let members = engine.members();
  *engine.accounts.down.lock().expect("down") = true;

  let body = with(hearing("half"), json!({ "people": ["user:7"] }));
  let listed = engine.ask("GET", "/speech-services", Some("7"), None).await;
  let made = engine.ask("POST", "/speech-services", None, Some(body)).await;

  let change = json!({ "label": "moved", "people": ["user:6"] });
  let changed = engine.ask("PATCH", &path, None, Some(change)).await;
  let deleted = engine.ask("DELETE", &path, None, None).await;

  for (status, refused) in [listed, made, changed, deleted] {
    assert_eq!((status, &refused["code"]), (StatusCode::BAD_GATEWAY, &json!("access-unchecked")));
  }

  *engine.accounts.down.lock().expect("down") = false;
  assert_eq!(engine.labels(None).await, ["closed"]);
  assert_eq!(engine.members(), members);

  // Someone the account service does not hold is a wrong pick, not an outage.
  let body = with(hearing("unknown"), json!({ "people": ["user:404"] }));
  let (status, refused) = engine.ask("POST", "/speech-services", None, Some(body)).await;

  assert_eq!((status, &refused["code"]), (StatusCode::BAD_REQUEST, &json!("bad-request")));
  assert_eq!(engine.labels(None).await, ["closed"]);
}

#[tokio::test]
async fn a_registration_that_does_not_fit_is_refused() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let refused = [
    (None, with(hearing("x"), json!({ "provider": "unheard-of" }))),
    (None, with(hearing("x"), json!({ "provider": "ears", "kind": "speech", "voice": "v" }))),
    (None, with(hearing("x"), json!({ "kind": "speech" }))),
    (None, with(hearing("x"), json!({ "voice": "v" }))),
    (None, with(hearing("x"), json!({ "label": " " }))),
    (None, with(hearing("x"), json!({ "model": "m".repeat(129) }))),
    (None, with(hearing("x"), json!({ "address": "ftp://api.example.com" }))),
    (None, with(hearing("x"), json!({ "everyone": true, "people": ["user:7"] }))),
    (None, with(hearing("x"), json!({ "people": ["user:*"] }))),
    (Some("7"), with(hearing("x"), json!({ "everyone": false }))),
    (Some("7"), with(hearing("x"), json!({ "people": [] }))),
    (Some("7"), with(hearing("x"), json!({ "address": "http://api.example.com" }))),
    (Some("7"), with(hearing("x"), json!({ "address": "https://127.0.0.1" }))),
  ];

  for (person, body) in refused {
    let (status, answer) = engine.ask("POST", "/speech-services", person, Some(body.clone())).await;

    assert_eq!((status, &answer["code"]), (StatusCode::BAD_REQUEST, &json!("bad-request")), "{body}");
  }

  assert!(engine.labels(None).await.is_empty() && engine.members().is_empty());

  // A change is held to the same rules as the whole it would make.
  let id = engine.register(Some("7"), hearing("mine")).await;
  let change = json!({ "address": "http://api.example.com" });
  let (status, _) = engine.ask("PATCH", &format!("/speech-services/{id}"), Some("7"), Some(change)).await;

  assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_key_is_said_to_be_held_and_never_answered() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let own = engine.register(Some("7"), hearing("mine")).await;
  let platform = engine.register(None, with(hearing("ours"), json!({ "everyone": true }))).await;
  let folder = scratch.root.join("env/users/7");

  std::fs::create_dir_all(&folder).expect("the person's folder is made");
  std::fs::write(folder.join(format!("voice-service-{own}.key")), "sentinel-own\n").expect("a key");
  std::fs::write(scratch.root.join("env").join(format!("voice-service-{platform}.key")), "  \n")
    .expect("an empty key");

  let (_, page) = engine.ask("GET", "/speech-services", Some("7"), None).await;
  let held: Vec<&Value> =
    page["items"].as_array().expect("items").iter().map(|item| &item["keyHeld"]).collect();

  assert_eq!(held, [&json!(true), &json!(false)]);
  assert!(!page.to_string().contains("sentinel"), "{page}");
}

#[tokio::test]
async fn an_accounts_own_registrations_are_counted_and_go_with_it() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  engine.register(Some("7"), hearing("one")).await;
  engine.register(Some("7"), hearing("two")).await;
  engine.register(Some("8"), hearing("another's")).await;
  engine.register(None, hearing("ours")).await;

  let counted = engine.ask("GET", "/accounts/7/removal", None, None).await;
  assert_eq!(counted, (StatusCode::OK, json!({ "counts": { "speechServices": 2 } })));

  // A run that stopped is run again.
  for removed in [2, 0] {
    let answer = engine.ask("DELETE", "/accounts/7", None, None).await;

    assert_eq!(answer, (StatusCode::OK, json!({ "removed": { "speechServices": removed } })));
  }

  assert!(engine.labels(Some("7")).await.is_empty());
  assert_eq!(engine.labels(Some("8")).await, ["another's"]);
  assert_eq!(engine.labels(None).await, ["ours"]);
}

#[tokio::test]
async fn the_forms_are_the_providers_own() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let (status, page) = engine.ask("GET", "/speech-providers", None, None).await;

  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    page["items"][1],
    json!({
      "key": "ears", "name": "Ears", "offers": [{ "kind": "hearing", "model": "model-h" }],
      "address": "https://api.example.com", "keyNeeded": true,
    })
  );
}

#[test]
fn a_persons_address_is_the_internets_alone() {
  let inside = [
    Ipv4Addr::LOCALHOST,
    Ipv4Addr::UNSPECIFIED,
    Ipv4Addr::new(10, 0, 0, 1),
    Ipv4Addr::new(100, 64, 0, 1),
    Ipv4Addr::new(169, 254, 169, 254),
  ];

  for at in inside {
    for written in [IpAddr::V4(at), IpAddr::V6(at.to_ipv6_mapped())] {
      assert!(!public(written), "{written}");

      let address = format!("https://{}", SocketAddr::new(written, 443));

      assert!(checked(Some(7), &address).is_err(), "{address}");
      assert!(checked(None, &address).is_ok(), "{address}");
    }
  }

  assert!(public(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
  // A number written whole is the same address.
  assert!(checked(Some(7), "https://2130706433").is_err());
  assert!(checked(Some(7), "https://api.example.com").is_ok());

  for address in ["http://api.example.com", "https://a:b@api.example.com", "https://api.example.com?k=1"] {
    assert!(checked(Some(7), address).is_err(), "{address}");
  }
}

#[tokio::test]
async fn a_name_that_resolves_inside_is_not_reached_by_a_persons_call() {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("https://localhost:{}", listener.local_addr().expect("its address").port());
  let clients = Clients::default();
  let client = clients.of(Some(7), &address).expect("a name is judged as it is resolved");
  let why = client.get(&address).send().await.expect_err("refused");

  assert!(format!("{why:?}").contains("stands on a private network"), "{why:?}");
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));
  let elsewhere = Router::new()
    .route("/", axum::routing::get(|| async { axum::response::Redirect::temporary("/elsewhere") }));
  tokio::spawn(async move { axum::serve(listener, elsewhere).await });

  let clients = Clients::default();
  let client = clients.of(None, &address).expect("the platform's stands anywhere");
  let answer = client.get(&address).send().await.expect("an answer");

  assert_eq!(answer.status(), StatusCode::TEMPORARY_REDIRECT);
}
