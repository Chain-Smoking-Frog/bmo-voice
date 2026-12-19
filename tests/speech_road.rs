//! A voice a speech API speaks (`docs/voice-plan.md`, 「Which road speaks a line」): its line is asked of the API its
//! folder's `voice.toml` names, with its key, model, voice and words, and no card; the API's sound is the synthesis's;
//! an API that refuses or does not answer fails the line naming it; a stop closes the call; and the install script
//! brings such a voice in by its declaration alone.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::speech::api;
use bmo_voice::store::voices::VoiceRow;
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::{SPOKEN, TOKEN, call, ended, served_with};
use super::scratch::Scratch;
use super::support::DataRoot;
use super::synthesis_clocks::{HandClock, long_on};

const KEY: &str = "a-speech-key";

#[derive(Clone, Copy, PartialEq)]
enum Answers {
  Sound,
  Refusal,
  Nothing,
}

/// A stand-in speech API: what it was asked, and whether the one call it never answers was let go.
struct Api {
  answers: Answers,
  asked: Mutex<Vec<(Option<String>, Value)>>,
  let_go: AtomicBool,
}

struct LetGo(Arc<Api>);

impl Drop for LetGo {
  fn drop(&mut self) {
    self.0.let_go.store(true, Ordering::SeqCst);
  }
}

/// One second of Ogg/Opus: the Opus header with its pre-skip, and a last page counting a second past it.
pub(crate) fn sound() -> Vec<u8> {
  let mut bytes = Vec::new();
  let mut writer = ogg::PacketWriter::new(&mut bytes);
  // Version 1, one channel, a pre-skip of 312 samples, 48 kHz, no gain, mapping family 0.
  let head = [b"OpusHead".as_slice(), &[1, 1, 56, 1, 128, 187, 0, 0, 0, 0, 0]].concat();

  writer
    .write_packet(head, 1, ogg::PacketWriteEndInfo::EndPage, 0)
    .expect("the header is written");
  writer
    .write_packet(vec![0_u8; 3], 1, ogg::PacketWriteEndInfo::EndStream, 48_312)
    .expect("the sound is written");
  drop(writer);

  bytes
}

async fn speech(State(api): State<Arc<Api>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
  let bearer = headers
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .map(str::to_owned);

  api.asked.lock().unwrap().push((bearer, body));

  match api.answers {
    Answers::Sound => sound().into_response(),
    Answers::Refusal => (StatusCode::BAD_REQUEST, "no voice called tester").into_response(),
    Answers::Nothing => {
      let _let_go = LetGo(Arc::clone(&api));

      std::future::pending().await
    }
  }
}

async fn speech_api(answers: Answers) -> (Arc<Api>, SocketAddr) {
  let api = Arc::new(Api {
    answers,
    asked: Default::default(),
    let_go: Default::default(),
  });
  let router = Router::new().route("/v1/audio/speech", post(speech)).with_state(Arc::clone(&api));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  (api, at)
}

/// A voice `name` of the table whose folder holds `declaration` as its `voice.toml`.
pub(crate) async fn voice(context: &Context, name: &str, declaration: &str) {
  let folder: PathBuf = context.settings.voices_folder().join(name);

  std::fs::create_dir_all(&folder).expect("the voice folder is made");
  std::fs::write(folder.join("voice.toml"), declaration).expect("the voice is declared");
  context
    .db
    .execute_unprepared(&format!(
      r#"INSERT INTO "voices" ("name", "checkpoint", "reference", "cfg", "steps", "set_at")
         VALUES ('{name}', '{}', '', 0, 0, 0)"#,
      folder.display()
    ))
    .await
    .expect("the voice is written");
}

pub(crate) fn declaration(at: SocketAddr, rest: &str) -> String {
  format!("engine = \"openai-speech\"\n\n[speech]\naddress = \"http://{at}/\"\n{rest}")
}

pub(crate) const NAMED: &str = "model = \"model-a\"\nvoice = \"tester\"\n";

/// The engine's routes with no master and no node in reach, and a voice `voice-api` of the API at `at`.
pub(crate) async fn engine(
  scratch: &Scratch,
  at: SocketAddr,
  rest: &str,
  clocks: Clocks,
) -> (Served, Router) {
  let served = served_with(scratch, None, None, clocks).await;

  voice(&served.context, "voice-api", &declaration(at, rest)).await;

  (served.clone(), router(served))
}

pub(crate) fn line(voice: &str) -> Value {
  json!({ "voiceName": voice, "text": "The backup finished.", "spoken": SPOKEN, "language": "ko", "chatId": -500,
          "kind": "summary" })
}

pub(crate) async fn taken(engine: &Router, voice: &str) -> Value {
  let (status, briefing) = call(engine, "POST", "/briefings", Some(line(voice))).await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");

  briefing
}

/// Ends once the API has been asked `calls` times.
async fn asked(api: &Api, calls: usize) {
  for _ in 0..400 {
    if api.asked.lock().unwrap().len() >= calls {
      return;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  panic!("the speech API was never asked");
}

#[tokio::test]
async fn a_speech_apis_voice_is_spoken_by_its_api_with_its_key_and_no_card() {
  let scratch = Scratch::new().await;
  let (api, at) = speech_api(Answers::Sound).await;
  let rest = format!("{NAMED}key_file = \"speech.token\"\n");

  std::fs::write(scratch.root.join("env/speech.token"), format!("{KEY}\n")).expect("the key is kept");

  let (served, engine) = engine(&scratch, at, &rest, Clocks::default()).await;

  voice(&served.context, "voice-open", &declaration(at, NAMED)).await;

  let (_, read) = call(&engine, "GET", "/voices/voice-api", None).await;

  assert_eq!((&read["engine"], &read["served"]), (&json!("openai-speech"), &json!(true)), "{read}");

  let briefing = taken(&engine, "voice-api").await;
  let over = ended(&engine, briefing["id"].as_i64().expect("an id")).await;

  assert_eq!((&over["state"], &over["durationMs"]), (&json!("done"), &json!(1_000)), "{over}");

  let request = axum::http::Request::builder()
    .uri(format!("/briefings/{}/sound", over["id"]))
    .header("authorization", format!("Bearer {TOKEN}"))
    .body(axum::body::Body::empty())
    .expect("a request");
  let answer = engine.clone().oneshot(request).await.expect("an answer");
  let kept = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  assert_eq!(kept.as_ref(), sound());

  let open = taken(&engine, "voice-open").await;
  let over = ended(&engine, open["id"].as_i64().expect("an id")).await;

  assert_eq!(over["state"], "done", "{over}");

  let body = json!({ "model": "model-a", "voice": "tester", "input": SPOKEN, "response_format": "opus" });

  assert_eq!(
    *api.asked.lock().unwrap(),
    [(Some(format!("Bearer {KEY}")), body.clone()), (None, body)]
  );
}

#[tokio::test]
async fn a_speech_apis_refusal_and_an_unnamed_field_fail_the_line_saying_so() {
  let scratch = Scratch::new().await;
  let (_, at) = speech_api(Answers::Refusal).await;
  let (served, engine) = engine(&scratch, at, NAMED, Clocks::default()).await;

  voice(&served.context, "voice-half", &declaration(at, "voice = \"tester\"\n")).await;

  let briefing = taken(&engine, "voice-api").await;
  let over = ended(&engine, briefing["id"].as_i64().expect("an id")).await;

  assert_eq!(over["state"], "failed", "{over}");
  assert_eq!(
    over["failure"],
    format!("the speech API at http://{at}/ answered 400 Bad Request: no voice called tester"),
    "{over}"
  );

  let briefing = taken(&engine, "voice-half").await;
  let over = ended(&engine, briefing["id"].as_i64().expect("an id")).await;

  assert_eq!(over["state"], "failed", "{over}");
  assert!(
    over["failure"].as_str().is_some_and(|why| why.contains("missing field `model`")),
    "{over}"
  );
}

#[tokio::test]
async fn a_silent_speech_api_fails_the_line_on_the_speech_answers_clock() {
  let scratch = Scratch::new().await;
  let (api, at) = speech_api(Answers::Nothing).await;
  let hand = HandClock::new();
  let clocks = Clocks {
    speech_answer: Duration::from_millis(300),
    ..long_on(&hand)
  };
  let (_, engine) = engine(&scratch, at, NAMED, clocks).await;
  let briefing = taken(&engine, "voice-api").await;

  asked(&api, 1).await;
  hand.advance(Duration::from_millis(400));

  let over = ended(&engine, briefing["id"].as_i64().expect("an id")).await;

  assert_eq!(
    over["failure"],
    format!("the speech API at http://{at}/ did not answer within 0.3 s"),
    "{over}"
  );
}

#[tokio::test]
async fn a_stop_ends_a_line_its_speech_api_has_not_answered_and_closes_the_call() {
  let scratch = Scratch::new().await;
  let (api, at) = speech_api(Answers::Nothing).await;
  let (_, engine) = engine(&scratch, at, NAMED, Clocks::default()).await;
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-api", "text": "A line.", "spoken": SPOKEN, "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!((&made["state"], &made["wait"]["on"]), (&json!("speaking"), &json!("speech")), "{made}");

  let briefing = taken(&engine, "voice-api").await;

  asked(&api, 2).await;

  let (status, stopped) = call(&engine, "POST", "/briefings/stop", Some(json!({ "chatId": -500 }))).await;

  assert_eq!(status, StatusCode::OK, "{stopped}");

  for _ in 0..400 {
    if api.let_go.load(Ordering::SeqCst) {
      break;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  assert!(api.let_go.load(Ordering::SeqCst), "the stopped line's call stayed open");

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{}", briefing["synthesisId"]), None).await;

  assert_eq!((&read["state"], &read["wait"]), (&json!("stopped"), &Value::Null), "{read}");
}

#[test]
fn a_voice_of_another_engine_has_no_speech_api_and_says_so() {
  let root = DataRoot::new("speech_road");
  let folder = root.0.join("voice-d");

  std::fs::create_dir_all(&folder).expect("the voice folder is made");
  std::fs::write(folder.join("voice.toml"), "engine = \"fish-s2-pro\"\n").expect("the voice is declared");

  let voice = VoiceRow {
    name: "voice-d".to_owned(),
    language: "ko".to_owned(),
    set_at: 0,
    checkpoint: folder.to_string_lossy().into_owned(),
    reference: String::new(),
    cfg: 0.0,
    steps: 0,
    style: String::new(),
    seed: 0,
    prompts: vec![],
    by_sentence: false,
  };

  assert_eq!(
    api::of(&voice).expect_err("no speech API speaks it"),
    "voice-d is a fish-s2-pro voice, which no speech API speaks"
  );
}

/// The install script run from the repository's top on the engine's settings, bringing in the folder `from`.
async fn install(scratch: &Scratch, name: &str, from: &std::path::Path) -> std::process::Output {
  tokio::process::Command::new("bun")
    .args(["scripts/voice-install.ts", "--add", name, "--checkpoint"])
    .arg(from)
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .env("BMO_VOICE_SETTINGS", scratch.root.join("env/voice.toml"))
    .kill_on_drop(true)
    .output()
    .await
    .expect("the script runs")
}

#[tokio::test]
async fn the_install_script_brings_a_speech_voice_in_by_its_declaration_alone() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let engine = router(served.clone());
  let from = scratch.root.join("given");

  std::fs::create_dir_all(&from).expect("the folder is made");
  std::fs::write(
    from.join("voice.toml"),
    "engine = \"openai-speech\"\n\n[speech]\naddress = \"http://[::1]:9\"\nvoice = \"tester\"\n",
  )
  .expect("the voice is declared");
  std::fs::write(from.join("lora.pt"), "weights").expect("a stray file stands");

  let refused = install(&scratch, "voice-given", &from).await;
  let why = String::from_utf8_lossy(&refused.stderr);

  assert!(!refused.status.success() && why.contains("names no model under [speech]"), "{why}");

  std::fs::write(from.join("voice.toml"), declaration(SocketAddr::from(([127, 0, 0, 1], 9)), NAMED))
    .expect("the voice is declared");

  let added = install(&scratch, "voice-given", &from).await;

  assert!(added.status.success(), "{}", String::from_utf8_lossy(&added.stderr));

  let kept: Vec<_> = std::fs::read_dir(served.context.settings.voices_folder().join("voice-given"))
    .expect("the voice's folder stands")
    .map(|entry| entry.expect("an entry").file_name())
    .collect();

  assert_eq!(kept, ["voice.toml"]);

  let (_, read) = call(&engine, "GET", "/voices/voice-given", None).await;

  assert_eq!((&read["engine"], &read["served"]), (&json!("openai-speech"), &json!(true)), "{read}");
}

#[tokio::test]
async fn the_install_declarations_voice_step_installs_bmo_as_a_speech_voice() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let engine = router(served.clone());
  let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
  let settings = scratch.root.join("env/voice.toml");
  let given = std::fs::read_to_string(&settings).expect("the settings stand");

  std::fs::write(&settings, format!("{given}\n[speech_server]\naddress = \"http://127.0.0.1:1\"\n"))
    .expect("the speech server is named");

  let release = scratch.root.join("prefix/bmo-voice/deploy");
  let bin = scratch.root.join("bin");

  std::fs::create_dir_all(&release).expect("the release is made");
  std::fs::create_dir_all(&bin).expect("the stand-ins' folder is made");
  std::os::unix::fs::symlink(repository.join("scripts"), release.join("scripts")).expect("the scripts");
  std::fs::copy(&settings, release.join("settings.toml")).expect("the release's settings");
  // The download answers the three files of the voice, in the folder it is told.
  std::fs::write(
    bin.join("uvx"),
    "#!/bin/sh\nfor to; do :; done\nmkdir -p \"$to\"\necho 'engine = \"supertonic-rvc\"' > \"$to/voice.toml\"\n\
     echo weights > \"$to/model.pth\"\necho index > \"$to/model.index\"\n",
  )
  .expect("the download is stood in");
  std::fs::set_permissions(bin.join("uvx"), std::os::unix::fs::PermissionsExt::from_mode(0o755))
    .expect("it runs");

  let declared: toml::Value = toml::from_str(
    &std::fs::read_to_string(repository.join("install.toml")).expect("the declaration stands"),
  )
  .expect("it reads");
  let step = declared["after"]
    .as_array()
    .expect("the after-steps")
    .iter()
    .find(|step| step["id"].as_str() == Some("bmo-voice"))
    .expect("the voice step");
  let path = format!("{}:{}", bin.display(), std::env::var("PATH").expect("a search path"));
  let shell = async |line: &str| {
    tokio::process::Command::new("sh")
      .args(["-c", line])
      .current_dir(repository)
      .env("PATH", &path)
      .env("BMO_INSTALL_PREFIX", scratch.root.join("prefix"))
      .env("BMO_DATA_DIR", &scratch.root)
      .env("BMO_VOICE_SETTINGS", &settings)
      .kill_on_drop(true)
      .output()
      .await
      .expect("the step runs")
  };

  assert!(!shell(step["done"].as_str().expect("its check")).await.status.success());

  let ran = shell(step["run"].as_str().expect("its script")).await;

  assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
  assert!(shell(step["done"].as_str().expect("its check")).await.status.success());

  for file in ["voice.toml", "model.pth", "model.index"] {
    assert!(scratch.root.join("voice/speech-voices/bmo").join(file).is_file(), "{file}");
  }

  let kept: toml::Value = toml::from_str(
    &std::fs::read_to_string(served.context.settings.voices_folder().join("bmo/voice.toml"))
      .expect("the voice stands"),
  )
  .expect("it reads");
  let speech = &kept["speech"];

  assert_eq!(
    ["address", "model", "voice", "key_file"].map(|field| speech[field].as_str()),
    [Some("http://127.0.0.1:0"), Some("supertonic-rvc"), Some("bmo"), Some("voice.token")]
  );

  let (_, read) = call(&engine, "GET", "/voices/bmo", None).await;

  assert_eq!((&read["engine"], &read["served"]), (&json!("openai-speech"), &json!(true)), "{read}");
}
