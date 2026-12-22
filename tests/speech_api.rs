//! The speech API (`docs/boundary-api.md`, 「The speech API」): every model is forwarded to the speech server through
//! the shell of the node of a card the master grants, its refusal keeping its status, and the card is given back as
//! the line ends or its caller goes; the models are the server's, and the voice servers are listed with the voices
//! each has installed, both with no card; lines waiting for their cards share one read of the master; and a request
//! the API does not take is refused before anything is taken in.

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Query, RawQuery, State};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bmo_voice::context::Clocks;
use bmo_voice::http::{Served, router};
use bmo_voice::settings::Settings;
use bmo_voice::speech::api::{self, SoundFormat};
use bmo_voice::speech::node::{WORK, node_shell};
use bmo_voice::store;
use futures_util::StreamExt;
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;
use tower::ServiceExt;

use super::briefings::{TOKEN, call, served_with};
use super::demands::{self, Answer};
use super::scratch::Scratch;
use super::speech_road::{declaration, sound, voice};
use super::synthesis_clocks::hub_nodes;

const INPUT: &str = "3 backups finished.";

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

/// A stand-in speech server: each call's bearer and body. It refuses the voice `nobody` and the model `nothing`, and
/// never answers the voice `slow`. The voice `pieces` sends the first half of the sound and the rest once the test
/// lets it; `cut` sends the first half and breaks off.
#[derive(Default)]
pub(crate) struct Server {
  asked: Mutex<Vec<(Option<String>, Value)>>,
  release: tokio::sync::Notify,
  /// Set once a sound sent in halves is let go of.
  let_go: Arc<AtomicBool>,
  /// Each hearing's content type, query and sound.
  heard: Mutex<Vec<(String, String, Vec<u8>)>>,
}

/// A stand-in hearing: the language `xx` is refused and `zz` is never answered.
async fn hearing(
  State(server): State<Arc<Server>>,
  headers: HeaderMap,
  RawQuery(query): RawQuery,
  sound: Bytes,
) -> Response {
  let kind = headers
    .get(header::CONTENT_TYPE)
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default();
  let query = query.unwrap_or_default();

  server.heard.lock().unwrap().push((kind.to_owned(), query.clone(), sound.to_vec()));

  if query == "language=zz" {
    std::future::pending::<()>().await;
  }

  if query == "language=xx" {
    return (StatusCode::BAD_REQUEST, "Unsupported language: xx").into_response();
  }

  Json(json!({ "text": "heard", "seconds": 1.5, "timings": { "hearMs": 5, "device": "card" } }))
    .into_response()
}

const TIMING: &str = r#"{"firstMs":7,"devices":["card"]}"#;

struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
  fn drop(&mut self) {
    self.0.store(true, Ordering::SeqCst);
  }
}

fn in_halves(server: &Arc<Server>, whole: bool) -> Response {
  let sound = sound();
  let half = sound.len() / 2;
  let server = Arc::clone(server);
  let guard = Arc::new(Dropped(Arc::clone(&server.let_go)));
  let pieces = futures_util::stream::unfold(0, move |step| {
    let sound = sound.clone();
    let server = Arc::clone(&server);
    let _held = Arc::clone(&guard);

    async move {
      match step {
        0 => Some((Ok(Bytes::from(sound[..half].to_vec())), 1)),
        1 if whole => {
          server.release.notified().await;

          Some((Ok(Bytes::from(sound[half..].to_vec())), 2))
        }
        1 => {
          server.release.notified().await;

          Some((Err(std::io::Error::other("the sound broke off")), 2))
        }
        _ => None,
      }
    }
  });

  (
    [
      (header::CONTENT_TYPE, "audio/ogg"),
      (header::HeaderName::from_static("speech-timing"), TIMING),
    ],
    Body::from_stream(pieces),
  )
    .into_response()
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

  if body["voice"] == "pieces" || body["voice"] == "cut" {
    return in_halves(&server, body["voice"] == "pieces");
  }

  if body["voice"] == "slow" {
    std::future::pending::<()>().await;
  }

  if body["response_format"] == "pcm" || body["voice"] == "bare" {
    return vec![1_u8, 0, 2, 0].into_response();
  }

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

async fn installed() -> Json<Value> {
  Json(json!({ "voices": ["voice-y", "voice-x"] }))
}

pub(crate) async fn speech_server(server: Arc<Server>) -> SocketAddr {
  serve(
    Router::new()
      .route("/v1/audio/speech", post(speech))
      .route("/v1/audio/transcriptions", post(hearing).layer(DefaultBodyLimit::disable()))
      .route("/v1/models", get(models))
      .route("/v1/voices", get(installed))
      .with_state(server),
  )
  .await
}

/// A port bound and let go, so nothing answers on it.
async fn nobody_at() -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");

  listener.local_addr().expect("its address")
}

/// The engine's settings read again with the speech server at `at`.
pub(crate) async fn name_server(scratch: &Scratch, served: &mut Served, at: SocketAddr) {
  let path = scratch.root.join("env").join("voice.toml");
  let text = std::fs::read_to_string(&path).expect("the settings stand");

  std::fs::write(&path, format!("{text}\n[speech_server]\naddress = \"http://{at}\"\n"))
    .expect("the settings are written");

  Arc::get_mut(&mut served.context).expect("nothing else holds the context yet").settings =
    Settings::read(&path).expect("the settings read");
}

/// `POST /v1/audio/speech`: the answer's status, content type and body.
pub(crate) async fn say(engine: &Router, key: Option<&str>, body: Value) -> (StatusCode, String, Vec<u8>) {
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

pub(crate) fn asked_for(model: &str, voice: &str) -> Value {
  json!({ "model": model, "voice": voice, "input": INPUT })
}

pub(crate) fn code(body: &[u8]) -> String {
  serde_json::from_slice::<Value>(body).expect("an error body")["code"]
    .as_str()
    .unwrap_or_default()
    .to_owned()
}

#[tokio::test]
async fn a_request_the_speech_api_does_not_take_is_refused_and_nothing_taken_in() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let db = served.context.db.clone();
  let engine = router(served);
  let mut mp3 = asked_for("model-b", "tester");
  let mut unknown_field = asked_for("model-b", "tester");
  let mut empty = asked_for("model-b", "tester");

  mp3["response_format"] = json!("mp3");
  unknown_field["speed"] = json!(2);
  empty["input"] = json!(" ");
  let mut unnamed = asked_for("model-b", "tester");
  let mut long = asked_for("model-b", "tester");

  unnamed["passage"] = json!("");
  long["passage"] = json!("p".repeat(65));

  for (body, expected) in [
    (asked_for("model-b", "tester"), (StatusCode::BAD_REQUEST, "unknown-model")),
    // No model is the engine's own.
    (asked_for("fish-s2-pro", "voice-b"), (StatusCode::BAD_REQUEST, "unknown-model")),
    (mp3, (StatusCode::BAD_REQUEST, "unsupported-format")),
    (unknown_field, (StatusCode::BAD_REQUEST, "bad-request")),
    (empty, (StatusCode::BAD_REQUEST, "bad-request")),
    (unnamed, (StatusCode::BAD_REQUEST, "bad-request")),
    (long, (StatusCode::BAD_REQUEST, "bad-request")),
  ] {
    let (status, _, bytes) = say(&engine, Some(TOKEN), body.clone()).await;

    assert_eq!((status, code(&bytes).as_str()), expected, "{body}");
  }

  let (status, _, bytes) = say(&engine, None, asked_for("model-b", "tester")).await;

  assert_eq!((status, code(&bytes).as_str()), (StatusCode::UNAUTHORIZED, "unauthorized"));
  assert!(store::syntheses::unfinished(&db).await.expect("the store answers").is_empty());
  assert!(store::syntheses::get(&db, 1).await.expect("the store answers").is_none());

  let (_, listed) = call(&engine, "GET", "/v1/models", None).await;

  assert_eq!(listed["data"], json!([]));
}

/// A stand-in hub whose nodes run every command in a real shell, their home a folder of the test's own, keeping each
/// command, the node it was for and what was handed to it. The node `node-down` is not attached to it.
pub(crate) struct ShellNode {
  home: PathBuf,
  commands: Mutex<Vec<(String, String)>>,
  inputs: Mutex<Vec<Vec<u8>>>,
  /// The paths written through the hub's upload.
  uploads: Mutex<Vec<String>>,
}

async fn hub_upload(
  State(node): State<Arc<ShellNode>>,
  Query(query): Query<HashMap<String, String>>,
  bytes: Bytes,
) -> Response {
  std::fs::write(&query["path"], &bytes).expect("the node takes the file");
  node.uploads.lock().unwrap().push(query["path"].clone());

  ([(header::CONTENT_TYPE, "text/event-stream")], "event: completed\ndata: {}\n\n").into_response()
}

const NODE_KEY: &str = "the-nodes-copy";

async fn shell_exec(
  State(node): State<Arc<ShellNode>>,
  Query(query): Query<HashMap<String, String>>,
  Json(asked): Json<Value>,
) -> Response {
  let agent = query["agent"].clone();

  if agent == "node-down" {
    return StatusCode::CONFLICT.into_response();
  }

  let command = asked["command"].as_str().expect("a command").to_owned();
  let mut shell = tokio::process::Command::new("bash");

  shell
    .arg("-c")
    .arg(&command)
    .env("HOME", &node.home)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true);

  if let Some(input) = asked["env"]["BMO_NODE_INPUT"].as_str() {
    node.inputs.lock().unwrap().push(STANDARD.decode(input).expect("it decodes"));
    shell.env("BMO_NODE_INPUT", input);
  }

  node.commands.lock().unwrap().push((agent, command));

  let mut child = shell.spawn().expect("the shell runs");
  let stdout = child.stdout.take().expect("its output");
  let (said, hears) = mpsc::unbounded_channel::<String>();

  // Each line the command writes goes out as it is written, as a hub streams it.
  tokio::spawn(async move {
    let mut lines = BufReader::new(stdout).lines();

    while let Ok(Some(line)) = lines.next_line().await {
      let chunk = STANDARD.encode(format!("{line}\n"));

      let _ = said.send(format!("event: stdout\ndata: {}\n\n", json!({ "chunk": { "base64": chunk } })));
    }

    let code = child.wait().await.ok().and_then(|status| status.code()).unwrap_or(1);

    let _ = said.send(format!("event: exit\ndata: {}\n\n", json!({ "code": code })));
  });

  (
    [(header::CONTENT_TYPE, "text/event-stream")],
    Body::from_stream(futures_util::stream::unfold(hears, |mut hears| async move {
      hears.recv().await.map(|event| (Ok::<_, std::convert::Infallible>(event), hears))
    })),
  )
    .into_response()
}

/// What is left in the node's call folder.
fn left_on(node: &ShellNode) -> Vec<std::ffi::OsString> {
  std::fs::read_dir(node.home.join("bmo-voice/spoken"))
    .expect("the call folder stands")
    .map(|file| file.expect("a file").file_name())
    .collect()
}

/// The engine with the speech server at `at` standing on its voice nodes, the node list `nodes`, each node keeping
/// its own copy of the token, and the master at `master` where one is named.
pub(crate) async fn served_on_nodes(
  scratch: &Scratch,
  at: SocketAddr,
  master: Option<SocketAddr>,
  nodes: &[&str],
) -> (Served, Arc<ShellNode>) {
  let home = scratch.root.join("node-home");

  std::fs::create_dir_all(home.join(".config/bmo-voice")).expect("the node's configuration folder is made");
  std::fs::write(home.join(".config/bmo-voice/speech.token"), format!("{NODE_KEY}\n"))
    .expect("the node's token is kept");

  let node = Arc::new(ShellNode {
    home,
    commands: Mutex::default(),
    inputs: Mutex::default(),
    uploads: Mutex::default(),
  });
  let routes = Router::new()
    .route("/exec", post(shell_exec))
    .route("/upload", post(hub_upload).layer(DefaultBodyLimit::disable()));
  let hub = serve(routes.with_state(Arc::clone(&node))).await;
  let token_file = scratch.root.join("hub.env");

  std::fs::write(&token_file, "JAKE_CONTROL_TOKEN=a-hub-token\n").expect("the hub's token is written");

  let service = hub_nodes(hub, token_file).await;
  let mut served = served_with(scratch, master, Some(service), Clocks::default()).await;

  name_server(scratch, &mut served, at).await;

  for (position, name) in nodes.iter().enumerate() {
    list_node(&served, name, position).await;
  }

  (served, node)
}

async fn list_node(served: &Served, name: &str, position: usize) {
  served
    .context
    .db
    .execute_unprepared(&format!(
      r#"INSERT INTO "voice_nodes" ("name", "position", "added_at") VALUES ('{name}', {position}, 0)"#
    ))
    .await
    .expect("the node is listed");
}

#[tokio::test]
async fn every_other_model_is_forwarded_to_the_speech_server_on_the_node_of_the_card_granted() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let ledger = served.context.settings.demands_folder();
  let engine = router(served);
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

  for (model, voice, expected, said) in [
    ("model-b", "nobody", (StatusCode::NOT_FOUND, "not-found"), "no voice nobody"),
    ("nothing", "tester", (StatusCode::BAD_REQUEST, "bad-request"), "no model nothing"),
  ] {
    let (status, _, bytes) = say(&engine, Some(TOKEN), asked_for(model, voice)).await;

    assert_eq!((status, code(&bytes).as_str()), expected, "{model} {voice}");
    assert!(String::from_utf8_lossy(&bytes).contains(said), "the server's own words are lost");
  }

  until("a line kept its card", async || {
    stand.given.lock().unwrap().len() == 3
      && std::fs::read_dir(&ledger).expect("the ledger stands").next().is_none()
  })
  .await;

  let asked = stand.asked.lock().unwrap().clone();
  let keys: BTreeSet<&str> = asked.iter().filter_map(|ask| ask["workKey"].as_str()).collect();

  assert_eq!(keys.len(), 3, "each line asks under a key of its own: {asked:?}");
  assert!(keys.iter().all(|key| key.starts_with(WORK)), "{keys:?}");
  assert_eq!(
    (&asked[0]["serviceName"], &asked[0]["count"], &asked[0]["ref"]),
    (&json!("voice"), &json!(1), &json!("voice speech in tester"))
  );
  assert!(
    asked.iter().all(|ask| ask["waitMs"] == json!(1000)),
    "a grant is answered as it is made: {asked:?}"
  );

  let heard = server.asked.lock().unwrap();
  let key = Some(format!("Bearer {NODE_KEY}"));

  assert_eq!(heard[0], (key.clone(), forwarded));
  assert!(heard.iter().all(|(bearer, _)| *bearer == key), "{heard:?}");

  let commands = node.commands.lock().unwrap();

  assert!(commands.iter().all(|(agent, _)| agent == "node-a"), "the granted node alone is called");
  assert!(
    commands.iter().all(|(_, command)| !command.contains(NODE_KEY)),
    "a token travelled with a call"
  );

  let left = left_on(&node);

  assert!(left.is_empty(), "{left:?}");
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
async fn a_caller_that_goes_while_its_line_is_spoken_gives_the_card_back_and_ends_the_call_on_the_node() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let waiting = tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("model-b", "slow")).await });

  until("the server was never asked", async || !server.asked.lock().unwrap().is_empty()).await;
  assert!(stand.given.lock().unwrap().is_empty(), "the card is held while the line is spoken");

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the card outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its caller", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_caller_that_goes_while_its_line_waits_for_a_card_gives_the_demand_back() {
  let scratch = Scratch::new().await;
  let (stand, master) = demands::master(Answer::Waiting, vec![Answer::Waiting]).await;
  let (served, node) = served_on_nodes(&scratch, nobody_at().await, Some(master), &[]).await;
  let engine = router(served);
  let waiting =
    tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await });

  until("the card was never asked", async || !stand.asked.lock().unwrap().is_empty()).await;

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the demand outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  assert!(node.commands.lock().unwrap().is_empty(), "no node is called without a card");
}

#[tokio::test]
async fn three_hundred_lines_waiting_for_a_card_share_one_read_of_the_master() {
  let scratch = Scratch::new().await;
  let (stand, master) = demands::master(Answer::Waiting, vec![Answer::Waiting]).await;
  let (served, _) = served_on_nodes(&scratch, nobody_at().await, Some(master), &[]).await;
  let engine = router(served);
  let open_files = || std::fs::read_dir("/proc/self/fd").map_or(0, Iterator::count);
  let before = open_files();
  let waiting: Vec<_> = (0..300)
    .map(|_| {
      let engine = engine.clone();

      tokio::spawn(async move { say(&engine, Some(TOKEN), asked_for("model-b", "tester")).await })
    })
    .collect();

  until("some line never asked its card", async || stand.asked.lock().unwrap().len() == 300).await;

  // Two further reads of the master: every waiting line has been through one by then.
  let read = stand.listed.load(Ordering::SeqCst);

  until("the master was not read again", async || {
    stand.listed.load(Ordering::SeqCst) >= read + 2
  })
  .await;

  let during = open_files();

  eprintln!("open files: {before} before 300 waiting lines, {during} while they wait");
  assert!(waiting.iter().all(|line| !line.is_finished()), "a line ended with no card");
  assert!(
    during < before + 200,
    "300 waiting lines hold {} files beyond the {before} before them",
    during - before
  );

  waiting.iter().for_each(tokio::task::JoinHandle::abort);
}

#[tokio::test]
async fn a_card_the_master_refuses_fails_the_line() {
  let scratch = Scratch::new().await;
  let master = demands::turning_down().await;
  let (served, node) = served_on_nodes(&scratch, nobody_at().await, Some(master), &[]).await;
  let (status, _, bytes) = say(&router(served), Some(TOKEN), asked_for("model-b", "tester")).await;
  let said = String::from_utf8_lossy(&bytes);

  assert_eq!((status, code(&bytes).as_str()), (StatusCode::INTERNAL_SERVER_ERROR, "failed"));
  assert!(said.contains("voice is placed on no node"), "{said}");
  assert!(node.commands.lock().unwrap().is_empty(), "no node is called without a card");
}

#[tokio::test]
async fn the_models_are_those_of_the_first_voice_node_whose_shell_answers_asked_with_no_card() {
  let scratch = Scratch::new().await;
  let at = speech_server(Arc::default()).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) =
    served_on_nodes(&scratch, at, Some(master), &["node-down", "node-b", "node-c"]).await;
  let (status, listed) = call(&router(served), "GET", "/v1/models", None).await;

  assert_eq!(status, StatusCode::OK, "{listed}");
  assert_eq!(
    listed,
    json!({ "object": "list", "data": [
      { "id": "model-b", "object": "model", "owned_by": "" },
    ] })
  );
  assert!(node.commands.lock().unwrap().iter().all(|(agent, _)| agent == "node-b"));
  assert!(stand.asked.lock().unwrap().is_empty(), "listing takes no card");
}

#[tokio::test]
async fn the_voice_servers_are_listed_with_the_voices_each_has_installed() {
  let scratch = Scratch::new().await;
  let at = speech_server(Arc::default()).await;
  let (served, _) = served_on_nodes(&scratch, at, None, &["node-a", "node-down"]).await;
  let (status, listed) = call(&router(served), "GET", "/voice-servers", None).await;

  assert_eq!(status, StatusCode::OK, "{listed}");
  assert_eq!(
    listed["items"],
    json!([
      { "nodeName": "node-a", "state": "running", "voiceNames": ["voice-x", "voice-y"] },
      { "nodeName": "node-down", "state": "absent", "voiceNames": [] },
    ])
  );
}

#[tokio::test]
async fn a_speech_server_that_is_down_fails_the_list_of_models_and_is_listed_absent() {
  let scratch = Scratch::new().await;
  let (served, _) = served_on_nodes(&scratch, nobody_at().await, None, &[]).await;
  let context = served.clone();
  let engine = router(served);
  let failed = async || {
    let (status, refused) = call(&engine, "GET", "/v1/models", None).await;

    assert_eq!(
      (status, &refused["code"]),
      (StatusCode::INTERNAL_SERVER_ERROR, &json!("failed")),
      "{refused}"
    );

    refused["error"].as_str().unwrap_or_default().to_owned()
  };

  assert!(failed().await.contains("no voice node is listed"));

  list_node(&context, "node-a", 0).await;

  let why = failed().await;

  assert!(why.starts_with("on node-a: ") && why.contains("curl on the node ended 7"), "{why}");

  let (_, listed) = call(&engine, "GET", "/voice-servers", None).await;

  assert_eq!(listed["items"], json!([{ "nodeName": "node-a", "state": "absent", "voiceNames": [] }]));
}

async fn say_streaming(engine: &Router, voice: &str) -> Response {
  let request = Request::builder()
    .method("POST")
    .uri("/v1/audio/speech")
    .header("content-type", "application/json")
    .header("authorization", format!("Bearer {TOKEN}"))
    .body(Body::from(asked_for("model-b", voice).to_string()))
    .expect("a request");

  tokio::time::timeout(Duration::from_secs(20), engine.clone().oneshot(request))
    .await
    .expect("the first sound never came")
    .expect("an answer")
}

#[tokio::test]
async fn the_first_sound_reaches_the_caller_before_the_line_is_spoken_to_its_end() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let answer = say_streaming(&engine, "pieces").await;

  assert_eq!(answer.status(), StatusCode::OK);

  let timing: Value = serde_json::from_str(
    answer
      .headers()
      .get("speech-timing")
      .and_then(|value| value.to_str().ok())
      .expect("a timing"),
  )
  .expect("it reads");

  assert_eq!(
    (&timing["firstMs"], &timing["devices"], &timing["node"]),
    (&json!(7), &json!(["card"]), &json!("node-a"))
  );
  assert!(timing["cardWaitMs"].is_u64() && timing["nodeMs"].is_u64(), "{timing}");

  let mut body = answer.into_body().into_data_stream();
  let first = tokio::time::timeout(Duration::from_secs(20), body.next())
    .await
    .expect("no sound came while the server held the rest back")
    .expect("a first piece")
    .expect("it reads");

  assert!(!first.is_empty() && first.len() < sound().len() && sound().starts_with(&first));
  assert!(stand.given.lock().unwrap().is_empty(), "the card is held while the line is spoken");

  server.release.notify_one();

  let mut heard = first.to_vec();

  while let Some(piece) =
    tokio::time::timeout(Duration::from_secs(20), body.next()).await.expect("the rest came")
  {
    heard.extend_from_slice(&piece.expect("it reads"));
  }

  assert_eq!(heard, sound());
  assert!(
    node.commands.lock().unwrap().len() >= 2,
    "the answer was followed a command after the first"
  );
  until("the card was not given back", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its sound", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_sound_that_breaks_off_after_its_first_byte_is_a_failure_and_gives_the_card_back() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let answer = say_streaming(&engine, "cut").await;

  assert_eq!(answer.status(), StatusCode::OK);

  let mut body = answer.into_body().into_data_stream();

  assert!(body.next().await.expect("a first piece").is_ok());
  server.release.notify_one();

  let mut failed = false;

  while let Some(piece) =
    tokio::time::timeout(Duration::from_secs(20), body.next()).await.expect("it ended")
  {
    failed |= piece.is_err();
  }

  assert!(failed, "a broken sound ended as a whole one");
  until("the card was not given back", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its sound", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_caller_that_goes_after_the_first_sound_ends_the_call_and_gives_the_card_back() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let answer = say_streaming(&engine, "pieces").await;
  let mut body = answer.into_body().into_data_stream();

  assert!(body.next().await.expect("a first piece").is_ok());
  assert!(stand.given.lock().unwrap().is_empty());

  drop(body);

  until("the card outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its caller", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_line_asked_of_a_node_as_pcm_comes_as_bare_samples_where_opus_must_be_ogg() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (served, _node) = served_on_nodes(&scratch, at, None, &["node-a"]).await;
  let context = &served.context;
  let shell = node_shell(&context.units, "node-a".to_owned(), &context.clocks)
    .await
    .expect("the node's shell");
  let address = format!("http://{at}");
  let line = api::Line {
    model: "model-b",
    voice: "bare",
    input: INPUT,
    passage: None,
  };
  let asked = async |format| api::speak_stream(&address, &shell, &line, format).await;
  let sound = asked(SoundFormat::Pcm).await.unwrap_or_else(|why| panic!("{why}"));

  assert_eq!(sound.first, [1, 0, 2, 0]);
  assert_eq!(server.asked.lock().unwrap()[0].1["response_format"], "pcm");
  assert!(asked(SoundFormat::Opus).await.is_err());
}

/// `POST` of `body` under the service's token: the answer as it starts.
pub(crate) async fn posted(engine: &Router, path: &str, kind: &str, body: Vec<u8>) -> Response {
  let request = Request::builder()
    .method("POST")
    .uri(path)
    .header("content-type", kind)
    .header("authorization", format!("Bearer {TOKEN}"))
    .body(Body::from(body))
    .expect("a request");

  engine.clone().oneshot(request).await.expect("an answer")
}

pub(crate) async fn body_of(answer: Response) -> Vec<u8> {
  axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body").to_vec()
}

#[tokio::test]
async fn a_sound_is_heard_on_the_node_of_the_card_granted_however_large_it_is() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  // One that a command of the node carries, and one past it, which goes up as a file.
  let sounds = [vec![7_u8; 1_000], (0..3_000_000_u32).map(|byte| byte as u8).collect()];

  for sound in &sounds {
    let answer = posted(&engine, "/hearings?language=ko", "audio/wav", sound.clone()).await;

    let status = answer.status();
    let body = body_of(answer).await;

    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let heard: Value = serde_json::from_slice(&body).expect("it reads");

    assert_eq!((&heard["text"], &heard["seconds"]), (&json!("heard"), &json!(1.5)), "{heard}");
    assert_eq!((&heard["timings"]["hearMs"], &heard["timings"]["node"]), (&json!(5), &json!("node-a")));
  }

  {
    let heard = server.heard.lock().unwrap();

    for (at, sound) in sounds.iter().enumerate() {
      assert_eq!((heard[at].0.as_str(), heard[at].1.as_str()), ("audio/wav", "language=ko"));
      assert!(&heard[at].2 == sound, "sound {at} did not arrive whole");
    }
  }

  assert_eq!(node.uploads.lock().unwrap().len(), 1, "the large sound alone goes up as a file");

  for (query, status, said) in [
    ("?language=xx", StatusCode::BAD_REQUEST, "Unsupported language"),
    ("?language=Korean", StatusCode::BAD_REQUEST, "letter code"),
    ("?prompt=a", StatusCode::BAD_REQUEST, "query"),
  ] {
    let answer = posted(&engine, &format!("/hearings{query}"), "audio/wav", vec![7]).await;

    assert_eq!(answer.status(), status, "{query}");
    assert!(String::from_utf8_lossy(&body_of(answer).await).contains(said), "{query}");
  }

  until("a hearing kept its card", async || stand.given.lock().unwrap().len() == 3).await;
  until("a hearing left its files", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_caller_that_goes_while_its_sound_is_heard_gives_the_card_back_and_ends_the_call_on_the_node() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let waiting = tokio::spawn(async move {
    posted(&engine, "/hearings?language=zz", "audio/wav", vec![7; 200_000]).await.status()
  });

  until("the server was never asked", async || !server.heard.lock().unwrap().is_empty()).await;
  assert!(stand.given.lock().unwrap().is_empty(), "the card is held while the sound is heard");

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the card outlived its caller", async || *stand.given.lock().unwrap() == [101]).await;
  until("the call outlived its caller", async || left_on(&node).is_empty()).await;
}

#[tokio::test]
async fn a_second_call_uses_the_held_card_with_no_demand_of_its_own_and_the_last_to_end_gives_it_back() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let held = engine.clone();
  let waiting =
    tokio::spawn(
      async move { posted(&held, "/hearings?language=zz", "audio/wav", vec![7]).await.status() },
    );

  until("the server was never asked", async || !server.heard.lock().unwrap().is_empty()).await;

  let answer = posted(&engine, "/hearings?language=ko", "audio/wav", vec![7]).await;

  assert_eq!(answer.status(), StatusCode::OK);
  assert_eq!(stand.asked.lock().unwrap().len(), 1, "the second call asked the master nothing");
  assert!(stand.given.lock().unwrap().is_empty(), "the card is still held by the first call");

  waiting.abort();
  assert!(waiting.await.is_err_and(|why| why.is_cancelled()));

  until("the last call kept the card", async || *stand.given.lock().unwrap() == [101]).await;
}

/// A WAV of a tenth of a second of silence at `rate`.
fn wav(rate: u32) -> Vec<u8> {
  let spec = hound::WavSpec {
    channels: 1,
    sample_rate: rate,
    bits_per_sample: 16,
    sample_format: hound::SampleFormat::Int,
  };
  let mut sound = std::io::Cursor::new(Vec::new());
  let mut writer = hound::WavWriter::new(&mut sound, spec).expect("a WAV");

  for _ in 0..rate / 10 {
    writer.write_sample(0_i16).expect("a sample");
  }

  writer.finalize().expect("the WAV ends");
  sound.into_inner()
}

#[tokio::test]
async fn a_turn_end_takes_a_16_khz_wav_and_fails_without_its_model() {
  let scratch = Scratch::new().await;
  let engine = router(served_with(&scratch, None, None, Clocks::default()).await);

  for (sound, status, code) in [
    (Vec::new(), StatusCode::BAD_REQUEST, "bad-request"),
    (vec![7; 100], StatusCode::BAD_REQUEST, "bad-request"),
    (wav(24_000), StatusCode::BAD_REQUEST, "bad-request"),
    (wav(16_000), StatusCode::INTERNAL_SERVER_ERROR, "failed"),
  ] {
    let answer = posted(&engine, "/turn-ends", "audio/wav", sound).await;
    let answered = answer.status();
    let body = String::from_utf8_lossy(&body_of(answer).await).into_owned();

    assert_eq!(answered, status, "{body}");
    assert!(body.contains(code), "{body}");
  }
}

#[tokio::test]
async fn a_line_is_said_by_its_voices_name_as_spoken_words_from_its_first_sound_on() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;

  for (name, theirs) in [("talker", "pieces"), ("plain", "tester")] {
    let named = format!("model = \"model-a\"\nvoice = \"{theirs}\"\n");

    voice(&served.context, name, &declaration(at, &named)).await;
  }

  let engine = router(served);
  let asked = |voice: &str, text: &str| {
    json!({ "voiceName": voice, "text": text, "language": "en" }).to_string().into_bytes()
  };
  let written = "## Done\n\n**Backups** finished, see [the notes](https://example.com/a).";
  let answer = posted(&engine, "/speech-streams", "application/json", asked("talker", written)).await;

  assert_eq!(answer.status(), StatusCode::OK);
  assert_eq!(answer.headers()[header::CONTENT_TYPE], "audio/pcm");
  assert_eq!(answer.headers()["speech-timing"], TIMING);

  // The answer stands while the API still holds the second half.
  let mut sound = answer.into_body().into_data_stream();
  let mut heard = sound.next().await.expect("a first piece").expect("it reads").to_vec();

  server.release.notify_one();

  while let Some(piece) = sound.next().await {
    heard.extend_from_slice(&piece.expect("it reads"));
  }

  assert_eq!(heard, self::sound());

  // A caller that goes after the first sound closes the call of the speech API.
  server.let_go.store(false, Ordering::SeqCst);

  let answer = posted(&engine, "/speech-streams", "application/json", asked("talker", "Again.")).await;
  let mut sound = answer.into_body().into_data_stream();

  sound.next().await.expect("a first piece").expect("it reads");
  assert!(!server.let_go.load(Ordering::SeqCst), "the call was closed while its caller listened");
  drop(sound);

  until("the call outlived its caller", async || server.let_go.load(Ordering::SeqCst)).await;

  {
    let asked = server.asked.lock().unwrap();
    let said = asked[0].1["input"].as_str().expect("words");

    assert_eq!(asked[0].1["response_format"], "pcm");
    assert!(said.contains("Backups finished, see the notes"), "{said}");
    assert!(!said.contains(['*', '#', '[']) && !said.contains("http"), "{said}");
  }

  let named =
    json!({ "voiceName": "talker", "text": "Once more.", "language": "en", "passage": "answer-2" })
      .to_string()
      .into_bytes();
  let answer = posted(&engine, "/speech-streams", "application/json", named).await;

  assert_eq!(answer.status(), StatusCode::OK);
  assert_eq!(server.asked.lock().unwrap().last().expect("a call").1["passage"], "answer-2");
  drop(answer);

  // A figure with no name beside it is said by the Korean rules the conversion holds.
  let figure = json!({ "voiceName": "plain", "text": "**40%**", "language": "ko" })
    .to_string()
    .into_bytes();
  let answer = posted(&engine, "/speech-streams", "application/json", figure).await;

  assert_eq!(answer.status(), StatusCode::OK);

  {
    let asked = server.asked.lock().unwrap();
    let said = asked.last().expect("a call").1["input"].as_str().expect("words");

    assert!(!said.is_empty() && !said.contains(['*', '4', '%']), "{said}");
  }

  for (voice, text, status) in
    [("nobody", "One.", StatusCode::NOT_FOUND), ("plain", "  ", StatusCode::BAD_REQUEST)]
  {
    let answer = posted(&engine, "/speech-streams", "application/json", asked(voice, text)).await;

    assert_eq!(answer.status(), status, "{voice} {text:?}");
  }
}

#[tokio::test]
async fn the_speech_api_forwards_a_line_asked_as_pcm() {
  let scratch = Scratch::new().await;
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (_stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(&scratch, at, Some(master), &[]).await;
  let engine = router(served);
  let mut body = asked_for("model-b", "tester");

  body["response_format"] = json!("pcm");

  let (status, kind, bytes) = say(&engine, Some(TOKEN), body).await;

  assert_eq!((status, kind.as_str(), bytes), (StatusCode::OK, "audio/pcm", vec![1, 0, 2, 0]));
  assert_eq!(server.asked.lock().unwrap()[0].1["response_format"], "pcm");
  assert!(server.asked.lock().unwrap()[0].1.get("passage").is_none(), "a passage nobody named");

  let mut body = asked_for("model-b", "tester");

  body["response_format"] = json!("pcm");
  body["passage"] = json!("answer-1");
  say(&engine, Some(TOKEN), body).await;

  assert_eq!(server.asked.lock().unwrap()[1].1["passage"], "answer-1");
}
