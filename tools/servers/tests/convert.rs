//! The conversion and reading entries (docs/boundary-api.md, 「The hosted tool」): their arguments, the conversion
//! said as text from the engine's answer, a reading written to the name table, and the engine's refusal said as the
//! call's own.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Path as RoutePath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{post, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use voice_servers_tool::{convert, read_convert_arguments, read_reading_arguments, reading_set};

/// What the stand-in engine was asked.
#[derive(Default)]
struct Engine {
  converted: Mutex<Vec<Value>>,
  named: Mutex<Vec<(String, Value)>>,
}

async fn conversion(State(engine): State<Arc<Engine>>, Json(body): Json<Value>) -> impl IntoResponse {
  engine.converted.lock().unwrap().push(body);

  (
    StatusCode::OK,
    Json(json!({
      "language": "ko",
      "converted": "비모가 피알을 열었다",
      "changed": [
        { "written": "BMO가", "said": "비모가", "rule": "name" },
        { "written": "PR", "said": "피알", "rule": "letters" },
      ],
      "left": [{ "written": "Kubernetes", "reason": "no_rule" }],
      "found": null,
      "spoken": "비모가 피알을 열었다",
    })),
  )
}

async fn name(
  State(engine): State<Arc<Engine>>,
  RoutePath(written): RoutePath<String>,
  Json(body): Json<Value>,
) -> impl IntoResponse {
  if body["ko"]
    .as_str()
    .is_some_and(|ko| ko.chars().any(|letter| letter.is_ascii_alphabetic()))
  {
    return (
      StatusCode::UNPROCESSABLE_ENTITY,
      Json(json!({ "code": "invalid", "error": "the Korean reading holds a roman letter" })),
    );
  }

  engine.named.lock().unwrap().push((written.clone(), body.clone()));

  (
    StatusCode::OK,
    Json(json!({
      "written": written,
      "ko": body["ko"],
      "en": body["en"],
    })),
  )
}

pub(crate) fn settings_at(name: &str, at: &str) -> (PathBuf, PathBuf) {
  let root =
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("voice-convert-{name}-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&root);

  std::fs::create_dir_all(root.join("env")).unwrap();
  std::fs::write(root.join("env").join("voice.token"), "a-token\n").unwrap();

  let settings = root.join("settings.toml");

  std::fs::write(
    &settings,
    format!(
      r#"listen = "127.0.0.1:0"
address = "http://{at}"
token_file = "voice.token"
database = "postgres:///unused"
data_root = "{}"

[units.node]
address = "http://[::1]:9"

[units.arbiter]
address = "http://[::1]:9"

[units.web]
address = "http://[::1]:9"
"#,
      root.display()
    ),
  )
  .unwrap();

  (root, settings)
}

async fn engine() -> (Arc<Engine>, String) {
  let engine = Arc::new(Engine::default());
  let app = Router::new()
    .route("/spoken-conversions", post(conversion))
    .route("/voice-names/{written}", put(name))
    .with_state(Arc::clone(&engine));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let at = listener.local_addr().unwrap().to_string();

  tokio::spawn(async move { axum::serve(listener, app).await });

  (engine, at)
}

// "the conversion takes words that hold something with an optional spoken line and language, and the reading takes a
// spelling that holds something with its two readings"
#[test]
fn the_arguments_are_read() {
  let asked = read_convert_arguments(&json!({ "text": "hi", "language": "en" })).unwrap();

  assert_eq!(asked.text, "hi");
  assert_eq!(asked.spoken, None);
  assert_eq!(asked.language.as_deref(), Some("en"));

  let reading = read_reading_arguments(&json!({ "written": "BMO", "ko": "비모" })).unwrap();

  assert_eq!(reading.written, "BMO");
  assert_eq!(reading.en, "");

  for (arguments, said) in [
    (json!({ "spoken": "hi" }), "text to convert"),
    (json!({ "text": " " }), "something to say"),
    (json!({ "text": "hi", "path": "a" }), "path"),
  ] {
    let refusal = read_convert_arguments(&arguments).unwrap_err();

    assert!(refusal.contains(said), "{refusal}");
  }

  for (arguments, said) in [
    (json!({ "ko": "x" }), "spelling"),
    (json!({ "written": " " }), "spelling to set"),
    (json!({ "written": "BMO", "id": 1 }), "id"),
  ] {
    let refusal = read_reading_arguments(&arguments).unwrap_err();

    assert!(refusal.contains(said), "{refusal}");
  }
}

// "the engine's conversion is said as text: the language, the converted words, each change with its rule, each left
// word with its reason, what the check found, and the spoken words"
#[tokio::test]
async fn a_conversion_is_said_as_text() {
  let (engine, at) = engine().await;
  let (root, settings) = settings_at("convert", &at);
  let asked = read_convert_arguments(&json!({ "text": "BMO가 PR을 열었다 Kubernetes" })).unwrap();
  let answer = convert(&settings, &asked).await;
  let said = answer.plain();

  assert!(!answer.is_error, "{said}");
  assert_eq!(
    said,
    "language: ko\nconverted: 비모가 피알을 열었다\nchanged: BMO가 -> 비모가 (name); PR -> 피알 (letters)\n\
     left: Kubernetes (no_rule)\nfound: nothing\nspoken: 비모가 피알을 열었다"
  );
  assert_eq!(
    engine.converted.lock().unwrap().clone(),
    [json!({ "text": "BMO가 PR을 열었다 Kubernetes", "spoken": null, "language": null })]
  );

  std::fs::remove_dir_all(&root).unwrap();
}

// "a reading is written under its spelling and said back, and the engine's refusal is the call's own"
#[tokio::test]
async fn a_reading_is_written_or_refused() {
  let (engine, at) = engine().await;
  let (root, settings) = settings_at("reading", &at);
  let set = |arguments: Value| {
    let asked = read_reading_arguments(&arguments).unwrap();
    let settings = settings.clone();

    async move { reading_set(&settings, &asked).await }
  };

  let answer = set(json!({ "written": "BMO", "ko": "비모", "en": "Beemo" })).await;

  assert!(!answer.is_error, "{}", answer.plain());
  assert_eq!(answer.plain(), "set BMO: Korean 비모, English Beemo");
  assert_eq!(
    engine.named.lock().unwrap().clone(),
    [("BMO".to_owned(), json!({ "ko": "비모", "en": "Beemo" }))]
  );

  let answer = set(json!({ "written": "ahas", "ko": "하스" })).await;

  assert_eq!(answer.plain(), "set ahas: Korean 하스, English (as written)");

  let refused = set(json!({ "written": "PR", "ko": "PR" })).await;

  assert!(refused.is_error);
  assert!(refused.plain().contains("holds a roman letter"), "{}", refused.plain());
  assert_eq!(engine.named.lock().unwrap().len(), 2);

  std::fs::remove_dir_all(&root).unwrap();
}
