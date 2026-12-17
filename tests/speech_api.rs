//! The speech API (`docs/boundary-api.md`, 「The speech API」): a line of the engine's own model is spoken on the node
//! of the card granted, as its input stands, and answered as OGG/Opus; every other model is forwarded to the speech
//! server under its token, directly or through the shell of the node the server stands on, its refusal keeping its
//! status; the models are the engine's and the server's; a request
//! the API does not take is refused before anything is taken in; and a caller that goes ends its line on the caller's
//! clock.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bmo_voice::context::{Clock, Clocks};
use bmo_voice::http::{Served, router};
use bmo_voice::settings::Settings;
use bmo_voice::store;
use bmo_voice::wire::SynthesisState;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::{Cards, Line, TOKEN, call, cards_master, line_master, served_with};
use super::scratch::Scratch;
use super::speech_road::sound;
use super::synthesis_clocks::{HandClock, hub_nodes, long_on, ran};

const SERVER_KEY: &str = "a-server-key";
const INPUT: &str = "3 backups finished.";

/// A stand-in hub whose node speaks every line at once, keeping what it was asked to say.
#[derive(Default)]
struct Node {
  asked: Mutex<Vec<Value>>,
}

fn wav() -> Vec<u8> {
  [b"RIFF".as_slice(), &[0; 40]].concat()
}

async fn exec(State(node): State<Arc<Node>>, Json(asked): Json<Value>) -> Response {
  let command = asked["command"].as_str().unwrap_or_default();
  let stdout = if command.contains("setsid") {
    let given = asked["env"]["BMO_NODE_INPUT"].as_str().expect("the line is handed over");
    let given = STANDARD.decode(given).expect("it decodes");

    node.asked.lock().unwrap().push(serde_json::from_slice(&given).expect("it reads"));

    "/stand-in/spoken\n".to_owned()
  } else if command.contains("flock -w") {
    "done 0\n{\"status\":200,\"seconds\":1.0}\n".to_owned()
  } else if command.contains("stat -c %s") {
    format!("{}\n", wav().len())
  } else if command.contains("base64 -w0") {
    STANDARD.encode(wav())
  } else {
    String::new()
  };

  ([(header::CONTENT_TYPE, "text/event-stream")], ran(&stdout)).into_response()
}

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

/// A stand-in speech server: each call's bearer and body. It refuses the voice `nobody` and the model `nothing`.
#[derive(Default)]
struct Server {
  asked: Mutex<Vec<(Option<String>, Value)>>,
}

fn bearer(headers: &HeaderMap) -> Option<String> {
  headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .map(str::to_owned)
}

async fn speech(
  State(server): State<Arc<Server>>,
  headers: HeaderMap,
  Json(body): Json<Value>,
) -> Response {
  server.asked.lock().unwrap().push((bearer(&headers), body.clone()));

  if body["voice"] == "nobody" {
    return (StatusCode::NOT_FOUND, "no voice nobody").into_response();
  }

  if body["model"] == "nothing" {
    return (StatusCode::BAD_REQUEST, "no model nothing").into_response();
  }

  sound().into_response()
}

async fn models(State(server): State<Arc<Server>>, headers: HeaderMap) -> Json<Value> {
  server.asked.lock().unwrap().push((bearer(&headers), Value::Null));

  Json(json!({ "object": "list", "data": [{ "id": "model-b", "object": "model", "created": 1 }] }))
}

async fn speech_server(server: Arc<Server>) -> SocketAddr {
  serve(
    Router::new()
      .route("/v1/audio/speech", post(speech))
      .route("/v1/models", get(models))
      .with_state(server),
  )
  .await
}

/// A port bound and let go, so nothing answers on it.
async fn nobody_at() -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");

  listener.local_addr().expect("its address")
}

/// The engine's settings read again with the speech server at `at`, on `node` where one is named, its token kept where
/// the settings' root has it.
async fn name_server(scratch: &Scratch, served: &mut Served, at: SocketAddr, node: Option<&str>) {
  let path = scratch.root.join("env").join("voice.toml");
  let text = std::fs::read_to_string(&path).expect("the settings stand");

  let node = node.map(|name| format!("node = \"{name}\"\n")).unwrap_or_default();

  std::fs::write(&path, format!("{text}\n[speech_server]\naddress = \"http://{at}\"\n{node}"))
    .expect("the settings are written");
  std::fs::create_dir_all(scratch.root.join("voice")).expect("the voice folder is made");
  std::fs::write(scratch.root.join("voice/speech.token"), format!("{SERVER_KEY}\n"))
    .expect("the token is kept");

  Arc::get_mut(&mut served.context).expect("nothing else holds the context yet").settings =
    Settings::read(&path).expect("the settings read");
}

/// `POST /v1/audio/speech`: the answer's status, content type and body.
async fn say(engine: &Router, key: Option<&str>, body: Value) -> (StatusCode, String, Vec<u8>) {
  let mut request = Request::builder()
    .method("POST")
    .uri("/v1/audio/speech")
    .header("content-type", "application/json");

  if let Some(key) = key {
    request = request.header("authorization", format!("Bearer {key}"));
  }

  let answer = engine
    .clone()
    .oneshot(request.body(Body::from(body.to_string())).expect("a request"))
    .await
    .expect("an answer");
  let status = answer.status();
  let kind = answer
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
    .to_owned();
  let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  (status, kind, bytes.to_vec())
}

fn asked_for(model: &str, voice: &str) -> Value {
  json!({ "model": model, "voice": voice, "input": INPUT })
}

fn code(body: &[u8]) -> String {
  serde_json::from_slice::<Value>(body).expect("an error body")["code"]
    .as_str()
    .unwrap_or_default()
    .to_owned()
}

#[tokio::test]
async fn the_engines_own_model_speaks_the_input_as_it_stands_on_the_node_road() {
  let scratch = Scratch::new().await;
  let node = Arc::new(Node::default());
  let hub = serve(Router::new().route("/exec", post(exec)).with_state(Arc::clone(&node))).await;
  let token_file = scratch.root.join("hub.env");

  std::fs::write(&token_file, "JAKE_CONTROL_TOKEN=a-hub-token\n").expect("the hub's token is written");

  let cards = Arc::new(Cards {
    granted: "voice:synthesis:1".to_owned(),
    asked: Default::default(),
    given: Default::default(),
  });
  let master = cards_master(cards).await;
  let nodes = hub_nodes(hub, token_file).await;
  let mut served = served_with(&scratch, Some(master), Some(nodes), Clocks::default()).await;
  // The encoder entry of this test's own: the wav carried back becomes the sound kept beside it.
  let synth = scratch.root.join("synth");

  std::fs::create_dir_all(&synth).expect("the folder is made");
  std::fs::write(synth.join("sound.ogg"), sound()).expect("the sound is kept");
  std::fs::write(
    synth.join("voice-tool.py"),
    "import json, shutil, sys\nshutil.copy('sound.ogg', json.load(sys.stdin)['arguments']['out'])\nprint('{}')\n",
  )
  .expect("the entry is written");
  Arc::get_mut(&mut served.context)
    .expect("nothing else holds the context yet")
    .settings
    .synth = Some(synth);

  let engine = router(served);
  let mut body = asked_for("fish-s2-pro", "voice-b");

  body["response_format"] = json!("opus");

  let (status, kind, bytes) = say(&engine, Some(TOKEN), body).await;

  assert_eq!(
    (status, kind.as_str()),
    (StatusCode::OK, "audio/ogg"),
    "{}",
    String::from_utf8_lossy(&bytes)
  );
  assert_eq!(bytes, sound());

  let asked = node.asked.lock().unwrap();

  assert_eq!(asked.len(), 1);
  assert_eq!(asked[0]["text"], INPUT);
}

#[tokio::test]
async fn every_other_model_is_forwarded_to_the_speech_server_and_its_models_listed_after_the_engines() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let mut served = served_with(&scratch, None, None, Clocks::default()).await;

  name_server(&scratch, &mut served, at, None).await;

  let engine = router(served);
  let (status, kind, bytes) = say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await;

  assert_eq!(
    (status, kind.as_str()),
    (StatusCode::OK, "audio/ogg"),
    "{}",
    String::from_utf8_lossy(&bytes)
  );
  assert_eq!(bytes, sound());

  for (model, voice, expected) in [
    ("model-b", "nobody", (StatusCode::NOT_FOUND, "not-found")),
    ("nothing", "tester", (StatusCode::BAD_REQUEST, "bad-request")),
  ] {
    let (status, _, bytes) = say(&engine, Some(TOKEN), asked_for(model, voice)).await;

    assert_eq!((status, code(&bytes).as_str()), expected, "{model} {voice}");
  }

  let (status, listed) = call(&engine, "GET", "/v1/models", None).await;

  assert_eq!(status, StatusCode::OK, "{listed}");
  assert_eq!(
    listed,
    json!({ "object": "list", "data": [
      { "id": "fish-s2-pro", "object": "model", "owned_by": "bmo-voice" },
      { "id": "model-b", "object": "model", "owned_by": "" },
    ] })
  );

  let asked = server.asked.lock().unwrap();
  let key = Some(format!("Bearer {SERVER_KEY}"));

  assert_eq!(
    asked[0],
    (
      key.clone(),
      json!({ "model": "model-b", "voice": "tester", "input": INPUT, "response_format": "opus" })
    )
  );
  assert!(asked.iter().all(|(bearer, _)| *bearer == key), "{asked:?}");
}

#[tokio::test]
async fn a_request_the_speech_api_does_not_take_is_refused_and_nothing_taken_in() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let db = served.context.db.clone();
  let engine = router(served);
  let mut mp3 = asked_for("fish-s2-pro", "voice-b");
  let mut unknown_field = asked_for("fish-s2-pro", "voice-b");
  let mut empty = asked_for("fish-s2-pro", "voice-b");

  mp3["response_format"] = json!("mp3");
  unknown_field["speed"] = json!(2);
  empty["input"] = json!(" ");

  for (body, expected) in [
    (asked_for("model-b", "tester"), (StatusCode::BAD_REQUEST, "unknown-model")),
    (asked_for("fish-s2-pro", "tester"), (StatusCode::NOT_FOUND, "not-found")),
    // A retired voice is none of the model's voices.
    (asked_for("fish-s2-pro", "voice-c"), (StatusCode::NOT_FOUND, "not-found")),
    (mp3, (StatusCode::BAD_REQUEST, "unsupported-format")),
    (unknown_field, (StatusCode::BAD_REQUEST, "bad-request")),
    (empty, (StatusCode::BAD_REQUEST, "bad-request")),
  ] {
    let (status, _, bytes) = say(&engine, Some(TOKEN), body.clone()).await;

    assert_eq!((status, code(&bytes).as_str()), expected, "{body}");
  }

  let (status, _, bytes) = say(&engine, None, asked_for("fish-s2-pro", "voice-b")).await;

  assert_eq!((status, code(&bytes).as_str()), (StatusCode::UNAUTHORIZED, "unauthorized"));
  assert!(store::syntheses::unfinished(&db).await.expect("the store answers").is_empty());
  assert!(store::syntheses::get(&db, 1).await.expect("the store answers").is_none());

  let (_, listed) = call(&engine, "GET", "/v1/models", None).await;

  assert_eq!(listed["data"].as_array().map(Vec::len), Some(1), "{listed}");
}

#[tokio::test]
async fn a_speech_server_that_is_down_fails_the_list_of_models_naming_it() {
  let scratch = Scratch::new().await;
  let mut served = served_with(&scratch, None, None, Clocks::default()).await;
  let at = nobody_at().await;

  name_server(&scratch, &mut served, at, None).await;

  let (status, refused) = call(&router(served), "GET", "/v1/models", None).await;

  assert_eq!(
    (status, &refused["code"]),
    (StatusCode::INTERNAL_SERVER_ERROR, &json!("failed")),
    "{refused}"
  );
  assert!(
    refused["error"]
      .as_str()
      .is_some_and(|why| why.contains(&format!("http://{at} did not answer"))),
    "{refused}"
  );
}

/// A stand-in hub whose node runs every command in a real shell, its home a folder of the test's own, keeping each
/// command and what was handed to it.
struct ShellNode {
  home: PathBuf,
  commands: Mutex<Vec<String>>,
  inputs: Mutex<Vec<Vec<u8>>>,
}

const NODE_KEY: &str = "the-nodes-copy";

async fn shell_exec(State(node): State<Arc<ShellNode>>, Json(asked): Json<Value>) -> Response {
  let command = asked["command"].as_str().expect("a command").to_owned();
  let mut shell = tokio::process::Command::new("bash");

  shell.arg("-c").arg(&command).env("HOME", &node.home).kill_on_drop(true);

  if let Some(input) = asked["env"]["BMO_NODE_INPUT"].as_str() {
    node.inputs.lock().unwrap().push(STANDARD.decode(input).expect("it decodes"));
    shell.env("BMO_NODE_INPUT", input);
  }

  node.commands.lock().unwrap().push(command);

  let done = shell.output().await.expect("the shell runs");

  (
    [(header::CONTENT_TYPE, "text/event-stream")],
    ran(&String::from_utf8_lossy(&done.stdout)),
  )
    .into_response()
}

/// The engine with the speech server at `at` standing on a node, which keeps its own copy of the token.
async fn served_on_a_node(scratch: &Scratch, at: SocketAddr) -> (Router, Arc<ShellNode>) {
  let home = scratch.root.join("node-home");

  std::fs::create_dir_all(home.join(".config/bmo-voice")).expect("the node's configuration folder is made");
  std::fs::write(home.join(".config/bmo-voice/speech.token"), format!("{NODE_KEY}\n"))
    .expect("the node's token is kept");

  let node = Arc::new(ShellNode {
    home,
    commands: Mutex::default(),
    inputs: Mutex::default(),
  });
  let hub = serve(Router::new().route("/exec", post(shell_exec)).with_state(Arc::clone(&node))).await;
  let token_file = scratch.root.join("hub.env");

  std::fs::write(&token_file, "JAKE_CONTROL_TOKEN=a-hub-token\n").expect("the hub's token is written");

  let nodes = hub_nodes(hub, token_file).await;
  let mut served = served_with(scratch, None, Some(nodes), Clocks::default()).await;

  name_server(scratch, &mut served, at, Some("node-b")).await;

  (router(served), node)
}

#[tokio::test]
async fn a_speech_server_on_a_node_is_called_through_its_shell_under_the_nodes_own_token() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (engine, node) = served_on_a_node(&scratch, at).await;
  let (status, kind, bytes) = say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await;

  assert_eq!(
    (status, kind.as_str()),
    (StatusCode::OK, "audio/ogg"),
    "{}",
    String::from_utf8_lossy(&bytes)
  );
  assert_eq!(bytes, sound());

  let forwarded =
    json!({ "model": "model-b", "voice": "tester", "input": INPUT, "response_format": "opus" });
  let handed: Value = serde_json::from_slice(&node.inputs.lock().unwrap()[0]).expect("it reads");

  assert_eq!(handed, forwarded);

  let (status, _, bytes) = say(&engine, Some(TOKEN), asked_for("model-b", "nobody")).await;

  assert_eq!((status, code(&bytes).as_str()), (StatusCode::NOT_FOUND, "not-found"));
  assert!(
    String::from_utf8_lossy(&bytes).contains("no voice nobody"),
    "the server's own words are lost"
  );

  let (status, listed) = call(&engine, "GET", "/v1/models", None).await;

  assert_eq!((status, &listed["data"][1]["id"]), (StatusCode::OK, &json!("model-b")), "{listed}");

  let asked = server.asked.lock().unwrap();
  let key = Some(format!("Bearer {NODE_KEY}"));

  assert_eq!(asked[0], (key.clone(), forwarded));
  assert!(asked.iter().all(|(bearer, _)| *bearer == key), "{asked:?}");

  let commands = node.commands.lock().unwrap();

  assert!(
    commands
      .iter()
      .all(|command| !command.contains(NODE_KEY) && !command.contains(SERVER_KEY)),
    "a token travelled with a call"
  );

  let left: Vec<_> = std::fs::read_dir(node.home.join("bmo-voice/spoken"))
    .expect("the call folder stands")
    .map(|file| file.expect("a file").file_name())
    .collect();

  assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_speech_server_that_is_down_on_its_node_fails_the_list_of_models_with_what_curl_said_there() {
  let scratch = Scratch::new().await;
  let (engine, _) = served_on_a_node(&scratch, nobody_at().await).await;
  let (status, refused) = call(&engine, "GET", "/v1/models", None).await;

  assert_eq!(
    (status, &refused["code"]),
    (StatusCode::INTERNAL_SERVER_ERROR, &json!("failed")),
    "{refused}"
  );
  assert!(
    refused["error"].as_str().is_some_and(|why| why.contains("curl on the node ended 7")),
    "{refused}"
  );
}

/// Ends once `holds` does, looked at again for a bounded while.
async fn until(what: &str, mut holds: impl AsyncFnMut() -> bool) {
  for _ in 0..400 {
    if holds().await {
      return;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  panic!("{what}");
}

#[tokio::test]
async fn a_speech_being_waited_for_outlasts_the_callers_clock_and_ends_on_it_once_its_caller_goes() {
  let scratch = Scratch::new().await;
  let hand = HandClock::new();
  let clocks = Clocks {
    caller_gone: Duration::from_millis(800),
    ..long_on(&hand)
  };
  let line = Arc::new(Line::default());
  let served = served_with(&scratch, Some(line_master(line).await), None, clocks).await;
  let context = Arc::clone(&served.context);
  let engine = router(served);
  let waiting =
    tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("fish-s2-pro", "voice-b")).await });
  let state = async || {
    store::syntheses::get(&context.db, 1)
      .await
      .expect("the store answers")
      .map(|row| row.state)
  };

  until("the line was never taken in", async || context.reads.last(1).is_some()).await;

  // Twice the caller's clock, a quarter at a time: each is read for the caller before the next.
  for _ in 0..8 {
    hand.advance(Duration::from_millis(200));
    until("the waiting request stopped reading its line", async || {
      context.reads.last(1) == Some(hand.now())
    })
    .await;
  }

  assert_eq!(state().await, Some(SynthesisState::Waiting));

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));
  hand.advance(Duration::from_millis(800));

  until("the line outlived its caller", async || state().await == Some(SynthesisState::Failed)).await;
}
