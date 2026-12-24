//! A briefing's alerts (`docs/boundary-api.md`, 「Briefings」): the sounds of its voice's folder joined into the line's
//! own sound where they are asked, the line said as it is without them where they are not to be had, and a line that
//! asks none left as its speech API answered it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::speech::alerts::{Alert, RATE};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::alerts::{pcm, tone, write};
use super::briefings::{TOKEN, call, ended, served_with};
use super::scratch::Scratch;
use super::speech_road::{NAMED, declaration, sound, voice};

const FIRST: &str = "세개를 고쳤습니다.";
const SECOND: &str = "배포할까요?";
const WRITTEN: &str = "3개를 고쳤습니다. 배포할까요?";
const ALERTS: &str =
  "\n[alerts]\ndone = \"done.wav\"\nquestion = \"question.wav\"\nmissing = \"missing.wav\"\n";

/// How the stand-in speech API answers a line asked as bare samples.
#[derive(Clone, Copy)]
enum Samples {
  Spoken,
  Refused,
  BrokenOff,
}

struct Api {
  samples: Samples,
  asked: Mutex<Vec<Value>>,
}

/// The samples a part is said in: quieter for the question, so each part's own are told apart.
fn said(words: &str) -> Vec<i16> {
  pcm(&tone(RATE, 1.5, if words == SECOND { 0.2 } else { 0.4 }))
}

fn bytes(samples: &[i16]) -> Vec<u8> {
  samples.iter().flat_map(|sample| sample.to_le_bytes()).collect()
}

async fn speech(State(api): State<Arc<Api>>, Json(body): Json<Value>) -> Response {
  api.asked.lock().unwrap().push(body.clone());

  if body["response_format"] == "opus" {
    return sound().into_response();
  }

  // Pieces of an odd length, which cut samples in two.
  let mut pieces = bytes(&said(body["input"].as_str().expect("the words")))
    .chunks(4_801)
    .map(|piece| Ok(piece.to_vec()))
    .collect::<Vec<_>>();

  match api.samples {
    Samples::Spoken => {}
    Samples::Refused => return (StatusCode::BAD_REQUEST, "opus alone").into_response(),
    Samples::BrokenOff => {
      pieces.truncate(1);
      pieces.push(Err(std::io::Error::other("gone")));
    }
  }

  Response::new(Body::from_stream(futures_util::stream::iter(pieces)))
}

struct Engine {
  api: Arc<Api>,
  routes: Router,
  folder: PathBuf,
  root: PathBuf,
}

impl Engine {
  /// An engine whose voice names the alerts `table` gives, and whose encoder runs `encoder` with what it was `asked`.
  async fn new(scratch: &Scratch, samples: Samples, table: &str, encoder: &str) -> Self {
    let api = Arc::new(Api {
      samples,
      asked: Mutex::default(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let at: SocketAddr = listener.local_addr().expect("its address");
    let speaking = Router::new().route("/v1/audio/speech", post(speech)).with_state(Arc::clone(&api));

    tokio::spawn(async move { axum::serve(listener, speaking).await });

    let served = served_with(scratch, None, None, Clocks::default()).await;
    let folder = served.context.settings.voice_folder().join("voices/voice-api");

    voice(&served.context, "voice-api", &format!("{}{table}", declaration(at, NAMED))).await;
    write(&folder.join("done.wav"), RATE, &[&tone(RATE, 0.2, 0.5)]);
    write(&folder.join("question.wav"), RATE, &[&tone(RATE, 0.3, 0.5)]);

    let synth = scratch.root.join("synth");

    std::fs::create_dir_all(&synth).expect("the synth folder is made");
    std::fs::write(scratch.root.join("made.ogg"), sound()).expect("an OGG");
    std::fs::write(
      synth.join("voice-tool.py"),
      format!(
        "import json, shutil, sys\nroot = {:?}\nasked = json.load(sys.stdin)['arguments']\n{encoder}\n",
        scratch.root
      ),
    )
    .expect("the encoder stands");

    let mut context: Context = (*served.context).clone();

    context.settings.synth = Some(synth);

    Self {
      api,
      routes: router(Served {
        context: Arc::new(context),
        ..served
      }),
      folder,
      root: scratch.root.clone(),
    }
  }

  async fn ask(&self, alerts: Value) -> (StatusCode, Value) {
    self.ask_said(Value::Null, alerts).await
  }

  /// A briefing asked with the caller's own spoken words, written as they are said, none where `spoken` is null.
  async fn ask_said(&self, spoken: Value, alerts: Value) -> (StatusCode, Value) {
    let mut line = json!({ "voiceName": "voice-api", "text": WRITTEN, "language": "ko", "chatId": -500,
                           "kind": "speech" });

    if !spoken.is_null() {
      line["text"] = spoken.clone();
      line["spoken"] = spoken;
    }

    if !alerts.is_null() {
      line["alerts"] = alerts;
    }

    call(&self.routes, "POST", "/briefings", Some(line)).await
  }

  /// A briefing spoken to its end.
  async fn spoken(&self, alerts: Value) -> Value {
    self.over(self.ask(alerts).await).await
  }

  /// A briefing taken in, at its end.
  async fn over(&self, (status, briefing): (StatusCode, Value)) -> Value {
    assert_eq!(status, StatusCode::CREATED, "{briefing}");

    ended(&self.routes, briefing["id"].as_i64().expect("an id")).await
  }

  async fn kept(&self, briefing: &Value) -> Vec<u8> {
    let request = Request::get(format!("/briefings/{}/sound", briefing["id"]))
      .header("authorization", format!("Bearer {TOKEN}"))
      .body(Body::empty())
      .expect("a request");
    let answer = self.routes.clone().oneshot(request).await.expect("an answer");

    axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body").to_vec()
  }

  /// What the speech API was asked: each line's words and the form asked of it.
  fn asked(&self) -> Vec<(String, String)> {
    let word = |value: &Value| value.as_str().expect("a word").to_owned();

    self
      .api
      .asked
      .lock()
      .unwrap()
      .iter()
      .map(|body| (word(&body["input"]), word(&body["response_format"])))
      .collect()
  }
}

/// An encoder that keeps the WAV it was handed and answers an OGG of its own.
const ENCODES: &str = "shutil.copy(asked['from_wav'], root + '/handed.wav')\n\
                       shutil.copy(root + '/made.ogg', asked['out'])\nprint(json.dumps({}))";
const ENCODES_NOTHING: &str =
  "print(json.dumps({'isError': True, 'content': [{'type': 'text', 'text': 'ERROR: no encoder'}]}))";

fn both() -> Value {
  let at = WRITTEN.chars().count() - SECOND.chars().count();

  json!([{ "sound": "question", "at": at }, { "sound": "done", "at": 0 }])
}

fn asked_whole() -> (String, String) {
  (format!("{FIRST} {SECOND}"), "opus".to_owned())
}

fn heard(file: &Path) -> Vec<i16> {
  hound::WavReader::open(file)
    .expect("the encoder was handed a WAV")
    .into_samples::<i16>()
    .map(|sample| sample.expect("a sample"))
    .collect()
}

#[tokio::test]
async fn each_alert_is_heard_before_the_words_it_was_asked_at() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
  let over = engine.spoken(both()).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(
    engine.asked(),
    [(FIRST.to_owned(), "pcm".to_owned()), (SECOND.to_owned(), "pcm".to_owned())]
  );

  let alert = |name: &str| Alert::read(&engine.folder.join(name)).expect("the alert reads");
  let (first, second) = (said(FIRST), said(SECOND));
  let line = [
    alert("done.wav").beside(&first),
    first.clone(),
    alert("question.wav").beside(&first),
    second,
  ]
  .concat();

  let handed = heard(&engine.root.join("handed.wav"));

  assert_eq!(handed.len(), line.len());
  // The opening alert is matched to the speech there when it is written, a second at least and not all of it.
  assert!(handed.iter().zip(&line).all(|(heard, meant)| heard.abs_diff(*meant) <= 40));
  assert_eq!(engine.kept(&over).await, sound());
}

#[tokio::test]
async fn a_line_with_no_alert_to_be_heard_is_kept_as_its_speech_api_answered_it() {
  let missing = json!([{ "sound": "missing", "at": 0 }, { "sound": "unnamed", "at": 0 }]);

  for (table, alerts) in [(ALERTS, Value::Null), ("", both()), (ALERTS, missing)] {
    let scratch = Scratch::new().await;
    let engine = Engine::new(&scratch, Samples::Spoken, table, ENCODES).await;
    let over = engine.spoken(alerts).await;

    assert_eq!(over["state"], "done", "{over}");
    assert_eq!(engine.asked(), [asked_whole()]);
    assert_eq!(engine.kept(&over).await, sound());
  }
}

#[tokio::test]
async fn an_alert_in_a_callers_spoken_words_is_heard_between_them_and_never_inside_one() {
  let whole = |words: &str| (words.to_owned(), "opus".to_owned());
  let part = |words: &str| (words.to_owned(), "pcm".to_owned());
  let both = format!("{FIRST} {SECOND}");
  let second = FIRST.chars().count() + 1;

  for (spoken, at, asked) in [
    (SECOND, 2, vec![whole(SECOND)]),
    (both.as_str(), second, vec![part(FIRST), part(SECOND)]),
  ] {
    let scratch = Scratch::new().await;
    let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
    let alerts = json!([{ "sound": "done", "at": at }]);
    let over = engine.over(engine.ask_said(json!(spoken), alerts).await).await;

    assert_eq!(over["state"], "done", "{over}");
    assert_eq!(engine.asked(), asked);
  }
}

#[tokio::test]
async fn a_line_whose_alert_file_stands_outside_the_voices_folder_is_said_without_it() {
  let scratch = Scratch::new().await;
  let table = "\n[alerts]\ndone = \"../outside.wav\"\n";
  let engine = Engine::new(&scratch, Samples::Spoken, table, ENCODES).await;

  write(&engine.folder.with_file_name("outside.wav"), RATE, &[&tone(RATE, 0.2, 0.5)]);

  let over = engine.spoken(json!([{ "sound": "done", "at": 0 }])).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(engine.asked(), [asked_whole()]);
}

#[tokio::test]
async fn a_line_that_cannot_be_joined_is_said_without_its_alerts() {
  for (samples, encoder) in [(Samples::Refused, ENCODES), (Samples::Spoken, ENCODES_NOTHING)] {
    let scratch = Scratch::new().await;
    let engine = Engine::new(&scratch, samples, ALERTS, encoder).await;
    let over = engine.spoken(both()).await;

    assert_eq!(over["state"], "done", "{over}");
    assert_eq!(engine.asked().last(), Some(&asked_whole()));
    assert_eq!(engine.kept(&over).await, sound());
  }
}

#[tokio::test]
async fn a_speech_api_that_breaks_off_fails_a_line_with_alerts() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::BrokenOff, ALERTS, ENCODES).await;
  let over = engine.spoken(both()).await;

  assert_eq!(over["state"], "failed", "{over}");
  assert_eq!(engine.asked().len(), 1);
}

#[tokio::test]
async fn a_briefing_of_more_than_eight_alerts_is_refused() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
  let (status, refused) = engine.ask(json!(vec![json!({ "sound": "done", "at": 0 }); 9])).await;

  assert_eq!(
    (status, &refused["code"]),
    (StatusCode::BAD_REQUEST, &json!("bad-request")),
    "{refused}"
  );
}
