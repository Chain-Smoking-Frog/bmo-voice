//! A briefing's alerts (`docs/boundary-api.md`, 「Briefings」): the sounds of its voice's folder joined into the line's
//! own sound where they are asked, the line said as it is without them where they are not to be had, and a line that
//! asks none left as its speech API answered it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use bmo_voice::context::{Clock, Clocks, Context};
use bmo_voice::events::Events;
use bmo_voice::http::{Served, router};
use bmo_voice::speech::alerts::{Alert, RATE, samples_of};
use bmo_voice::wire::Event;
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::sync::broadcast::Receiver;
use tower::ServiceExt;

use super::alerts::{pcm, tone, under, write};
use super::briefings::{TOKEN, call, ended, served_with};
use super::scratch::Scratch;
use super::sounding::heard as heard_event;
use super::speech_road::{NAMED, declaration, sound, voice};
use super::synthesis_clocks::HandClock;

const FIRST: &str = "세개를 고쳤습니다.";
const SECOND: &str = "배포할까요?";
const WRITTEN: &str = "3개를 고쳤습니다. 배포할까요?";
const ALERTS: &str =
  "\n[alerts]\ndone = \"done.wav\"\nquestion = \"question.wav\"\nmissing = \"missing.wav\"\n";

/// The bytes of each piece the stand-in speech API answers bare samples in: an odd count, which cuts samples in two.
const PIECE: usize = 4_801;

/// The pieces that hold 0.6 s of speech: enough to tell how loud it is, and less than a second.
const ENOUGH: usize = 6;

/// The pieces that hold more than the first second of speech, the longest an opening alert waits for.
const PAST_A_SECOND: usize = 11;

/// How the stand-in speech API answers a line asked as bare samples.
#[derive(Clone, Copy, Debug)]
enum Samples {
  Spoken,
  /// Opening quietly and growing loud.
  Rising,
  Refused,
  Empty,
  /// Never answered.
  Silent,
  /// So many pieces, and then the call broken off.
  BrokenOff(usize),
  /// So many pieces, and the rest once the test opens the gate.
  Held(usize),
  /// Every request spoken but the second, answered with nothing once the test opens the gate.
  SecondEmpty,
  /// Every request spoken but the second, refused once the test opens the gate.
  SecondRefused,
  /// Every request spoken but the second, never answered.
  SecondSilent,
  /// Every request spoken, the second only once the test opens the gate.
  SecondHeld,
  /// The first part spoken; all bare samples after it refused, and the whole line answered, each once the test opens
  /// the gate.
  LaterRefused,
  /// The part of this number answered in another form, and every other spoken.
  Other(usize, Form),
  /// The part of this number answered with another form's opening alone and its call left open, and every other spoken.
  Unended(usize, Form),
  /// This text answered for every part, and nothing after it.
  Said(&'static str),
  /// The part of this number answered with these bytes alone, and every other spoken.
  Only(usize, &'static [u8]),
  /// The part of this number broken off after so many bytes, and every other spoken.
  Cut(usize, usize),
  /// Spoken, each part opening a byte at a time, and all but its first bytes sent once the test opens the gate.
  Trickled,
  /// Spoken, each part's speech opening on these samples.
  Opening(&'static [i16]),
}

/// An answer that is no bare samples: the type it names, where it names one, and the pieces it opens in.
#[derive(Clone, Copy, Debug)]
struct Form {
  kind: Option<&'static str>,
  opening: &'static [&'static [u8]],
}

struct Api {
  samples: Mutex<Samples>,
  asked: Mutex<Vec<Value>>,
  gate: Semaphore,
}

impl Api {
  async fn opened(&self) {
    self.gate.acquire().await.expect("the gate stands").forget();
  }
}

/// The samples a part is said in: quieter for the question, so each part's own are told apart, and beginning and
/// ending away from nothing, so an end left as it is shows at a join.
fn said(words: &str) -> Vec<i16> {
  pcm(&tone(RATE, 1.6, if words == SECOND { 0.2 } else { 0.4 }))[14..][..RATE as usize * 3 / 2].to_vec()
}

/// How loud the loud speech of a line that opens quietly is.
const LOUD: f64 = 0.4;

/// A part that opens 30 dB under its loud speech.
fn rising() -> Vec<i16> {
  pcm(&[tone(RATE, 0.6, under(46.0)), tone(RATE, 0.9, LOUD)].concat())
}

fn bytes(samples: &[i16]) -> Vec<u8> {
  samples.iter().flat_map(|sample| sample.to_le_bytes()).collect()
}

/// A part whose speech opens on these samples.
fn opening(first: &[i16], words: &str) -> Vec<i16> {
  [first, &said(words)].concat()
}

/// An answer in another form and `rest` after its opening, each piece sent once the stream waits.
fn other(form: Form, rest: impl Stream<Item = Vec<u8>> + Send + 'static) -> Response {
  let opening = futures_util::stream::iter(form.opening).map(|piece| piece.to_vec());
  let sent = opening.chain(rest).then(async |piece| {
    tokio::time::sleep(Duration::from_millis(1)).await;

    Ok::<_, std::io::Error>(piece)
  });
  let mut answer = Response::new(Body::from_stream(sent));

  if let Some(kind) = form.kind {
    answer.headers_mut().insert("content-type", HeaderValue::from_static(kind));
  }

  answer
}

async fn speech(State(api): State<Arc<Api>>, Json(body): Json<Value>) -> Response {
  let samples = *api.samples.lock().unwrap();
  let nth = {
    let mut asked = api.asked.lock().unwrap();

    asked.push(body.clone());
    asked.len()
  };

  if body["response_format"] == "opus" {
    if matches!(samples, Samples::LaterRefused) {
      api.opened().await;
    }

    return sound().into_response();
  }

  let words = body["input"].as_str().expect("the words");
  let spoken = match samples {
    Samples::Rising => rising(),
    Samples::Opening(first) => opening(first, words),
    _ => said(words),
  };
  let mut pieces = bytes(&spoken).chunks(PIECE).map(<[u8]>::to_vec).collect::<Vec<_>>();

  let rest = match samples {
    Samples::Refused => return (StatusCode::BAD_REQUEST, "opus alone").into_response(),
    Samples::SecondRefused if nth == 2 => {
      api.opened().await;

      return (StatusCode::BAD_REQUEST, "opus alone").into_response();
    }
    Samples::LaterRefused if nth >= 2 => {
      api.opened().await;

      return (StatusCode::BAD_REQUEST, "opus alone").into_response();
    }
    Samples::SecondHeld if nth == 2 => {
      api.opened().await;

      vec![]
    }
    Samples::Other(part, form) if nth == part => return other(form, futures_util::stream::iter(pieces)),
    Samples::Unended(part, form) if nth == part => return other(form, futures_util::stream::pending()),
    Samples::Silent => std::future::pending().await,
    Samples::SecondSilent if nth == 2 => std::future::pending().await,
    Samples::Empty => return ().into_response(),
    Samples::Said(text) => return Response::new(Body::from(text)),
    Samples::Only(part, alone) if nth == part => return Response::new(Body::from(alone)),
    Samples::Cut(part, after) if nth == part => {
      pieces = vec![bytes(&spoken)[..after].to_vec()];

      vec![]
    }
    Samples::Trickled => {
      let whole = pieces.concat();
      let (slow, rest) = whole.split_at(3_000);

      pieces = slow.chunks(1).chain([rest]).map(<[u8]>::to_vec).collect();
      pieces.split_off(20)
    }
    Samples::SecondEmpty if nth == 2 => {
      api.opened().await;

      return ().into_response();
    }
    Samples::BrokenOff(after) | Samples::Held(after) => pieces.split_off(after),
    Samples::Spoken
    | Samples::Rising
    | Samples::Opening(_)
    | Samples::SecondEmpty
    | Samples::SecondRefused
    | Samples::SecondSilent
    | Samples::SecondHeld
    | Samples::LaterRefused
    | Samples::Only(..)
    | Samples::Cut(..)
    | Samples::Other(..)
    | Samples::Unended(..) => vec![],
  };
  let then = async move {
    match samples {
      // The pieces before it are sent once the stream waits.
      Samples::BrokenOff(_) => {
        tokio::task::yield_now().await;

        vec![Err(std::io::Error::other("gone"))]
      }
      // A connection broken at once would take the bytes before it along.
      Samples::Cut(part, _) if nth == part => {
        tokio::time::sleep(Duration::from_millis(20)).await;

        vec![Err(std::io::Error::other("gone"))]
      }
      Samples::Held(_) | Samples::Trickled => {
        api.opened().await;

        rest.into_iter().map(Ok).collect()
      }
      _ => vec![],
    }
  };
  let first = futures_util::stream::iter(pieces.into_iter().map(Ok));

  Response::new(Body::from_stream(
    first.chain(futures_util::stream::once(then).flat_map(futures_util::stream::iter)),
  ))
}

struct Engine {
  api: Arc<Api>,
  events: Events,
  routes: Router,
  folder: PathBuf,
  syntheses: PathBuf,
  root: PathBuf,
}

impl Engine {
  /// An engine whose voice names the alerts `table` gives, and whose encoder runs `encoder` with what it was `asked`.
  async fn new(scratch: &Scratch, samples: Samples, table: &str, encoder: &str) -> Self {
    Self::on(scratch, samples, table, encoder, Clocks::default()).await
  }

  async fn on(scratch: &Scratch, samples: Samples, table: &str, encoder: &str, clocks: Clocks) -> Self {
    let api = Arc::new(Api {
      samples: Mutex::new(samples),
      asked: Mutex::default(),
      gate: Semaphore::new(0),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let at: SocketAddr = listener.local_addr().expect("its address");
    let speaking = Router::new().route("/v1/audio/speech", post(speech)).with_state(Arc::clone(&api));

    tokio::spawn(async move { axum::serve(listener, speaking).await });

    let served = served_with(scratch, None, None, clocks).await;
    let folder = served.context.settings.voice_folder().join("voices/voice-api");
    let syntheses = served.context.settings.voice_folder().join("syntheses");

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
      events: served.events.clone(),
      routes: router(Served {
        context: Arc::new(context),
        ..served
      }),
      folder,
      syntheses,
      root: scratch.root.clone(),
    }
  }

  /// The stand-in speech API answering this way from now on, with nothing asked of it yet.
  fn answers(&self, samples: Samples) {
    *self.api.samples.lock().unwrap() = samples;
    self.api.asked.lock().unwrap().clear();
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

  async fn sound(&self, briefing: &Value) -> Response {
    let request = Request::get(format!("/briefings/{}/sound", briefing["id"]))
      .header("authorization", format!("Bearer {TOKEN}"))
      .body(Body::empty())
      .expect("a request");

    self.routes.clone().oneshot(request).await.expect("an answer")
  }

  /// The line the encoder was handed for a briefing, as samples.
  fn handed(&self, briefing: &Value) -> Vec<i16> {
    heard(&self.root.join(format!("handed-{}.ogg.wav", briefing["synthesisId"])))
  }

  async fn kept(&self, briefing: &Value) -> Vec<u8> {
    let answer = self.sound(briefing).await;

    axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body").to_vec()
  }

  /// Once the speech API was asked this many times.
  async fn asked_for(&self, times: usize) {
    let asked = async {
      while self.asked().len() < times {
        tokio::time::sleep(Duration::from_millis(5)).await;
      }
    };

    tokio::time::timeout(Duration::from_secs(10), asked)
      .await
      .expect("the speech API is asked");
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
const ENCODES: &str = "shutil.copy(asked['from_wav'], root + '/handed-' + asked['out'].split('/')[-1] + '.wav')\n\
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

fn asked_part(words: &str) -> (String, String) {
  (words.to_owned(), "pcm".to_owned())
}

/// Holds a line's events, from here to its end, to no second word of its sounding.
async fn told_sounding_no_more(events: &mut Receiver<Event>) {
  loop {
    let event = events.recv().await.expect("the event log is open");

    assert_ne!(event.kind, "briefing.sounding", "a line is told sounding once");

    if event.kind == "briefing.ended" {
      break;
    }
  }
}

fn heard(file: &Path) -> Vec<i16> {
  hound::WavReader::open(file)
    .expect("the encoder was handed a WAV")
    .into_samples::<i16>()
    .map(|sample| sample.expect("a sample"))
    .collect()
}

/// Holds a line to the sounds it is joined from, one after another: each as it stands but for the fades at the joins,
/// where both sounds rest at nothing. An alert is matched to the speech there when it is written, which may not be all
/// of it.
fn assert_joined(line: &[i16], sounds: &[Vec<i16>]) {
  let fade = RATE as usize / 200;
  let mut from = 0;

  for (at, sound) in sounds.iter().enumerate() {
    let heard = &line[from..from + sound.len()];
    let inner = fade..sound.len() - fade;

    assert!(
      heard[inner.clone()]
        .iter()
        .zip(&sound[inner])
        .all(|(heard, meant)| heard.abs_diff(*meant) <= 40),
      "sound {at} is not the one asked there"
    );

    if at > 0 {
      assert_eq!((line[from - 1], line[from]), (0, 0), "sound {at} is joined to the one before it");
    }

    from += sound.len();
  }

  assert_eq!(line.len(), from);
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
  ];

  assert_joined(&engine.handed(&over), &line);
  assert_eq!(engine.kept(&over).await, sound());
}

#[tokio::test]
async fn an_opening_alert_is_heard_before_a_second_of_speech_has_come() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Held(ENOUGH), ALERTS, ENCODES).await;
  let mut events = engine.events.listen();
  let (status, briefing) = engine.ask(json!([{ "sound": "done", "at": 0 }])).await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");
  tokio::time::timeout(Duration::from_secs(10), heard_event(&mut events, "briefing.sounding"))
    .await
    .expect("the alert is heard while the speech stands at 0.6 s");
  engine.api.gate.add_permits(1);

  let over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")).await;

  assert_eq!(over["state"], "done", "{over}");
}

#[tokio::test]
async fn an_alert_opening_a_line_that_begins_quietly_is_as_loud_as_its_loud_speech() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Rising, ALERTS, ENCODES).await;
  let over = engine.spoken(json!([{ "sound": "done", "at": 0 }])).await;

  assert_eq!(over["state"], "done", "{over}");

  let alert = Alert::read(&engine.folder.join("done.wav")).expect("the alert reads").beside(&[]).len();
  let handed = engine.handed(&over);
  let peak = handed[..alert].iter().map(|sample| sample.unsigned_abs()).max().expect("an alert");
  let apart = 20.0 * (f64::from(peak) / (LOUD * 32_767.0)).log10();

  assert!(apart.abs() <= 3.0, "{apart} dB apart");
}

#[tokio::test]
async fn a_line_with_alerts_is_read_as_it_grows_up_to_the_whole_that_is_encoded() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Held(ENOUGH), ALERTS, ENCODES).await;
  let mut events = engine.events.listen();
  let (status, briefing) = engine.ask(both()).await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");
  heard_event(&mut events, "briefing.sounding").await;

  let growing = engine.sound(&briefing).await;

  assert_eq!(growing.headers()["content-type"], "audio/wav");

  let mut growing = growing.into_body().into_data_stream();
  let mut read = growing.next().await.expect("the first sound").expect("bytes").to_vec();

  assert_eq!(&read[..4], b"RIFF");
  // Each part's rest, sent only once the line is being read.
  engine.api.gate.add_permits(2);

  while let Some(bytes) = growing.next().await {
    read.extend_from_slice(&bytes.expect("the sound goes on"));
  }

  let over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(samples_of(&read[44..]), engine.handed(&over));
  assert_eq!(engine.kept(&over).await, sound());
}

#[tokio::test]
async fn a_line_stopped_in_its_second_part_is_cut_and_leaves_no_file() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Held(ENOUGH), ALERTS, ENCODES).await;
  let mut events = engine.events.listen();
  let (status, briefing) = engine.ask(both()).await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");
  heard_event(&mut events, "briefing.sounding").await;

  let mut growing = engine.sound(&briefing).await.into_body().into_data_stream();
  let alert =
    |name: &str| Alert::read(&engine.folder.join(name)).expect("the alert reads").beside(&[]).len();
  // Past the first part and the alert after it, so the second part itself is being heard.
  let second = 44 + (alert("done.wav") + said(FIRST).len() + alert("question.wav")) * 2;
  let mut read = 0;

  engine.api.gate.add_permits(1);

  while read <= second {
    read += growing.next().await.expect("the sound goes on").expect("bytes").len();
  }

  let made = engine.syntheses.join(format!("{}.wav", briefing["synthesisId"]));

  assert!(made.is_file(), "the line grows in {}", made.display());

  let (status, stopped) =
    call(&engine.routes, "POST", "/briefings/stop", Some(json!({ "chatId": -500 }))).await;

  assert_eq!(status, StatusCode::OK, "{stopped}");

  while growing.next().await.expect("the sound is cut before it ends").is_ok() {}

  let over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")).await;

  assert_eq!(over["state"], "stopped", "{over}");
  assert_eq!(std::fs::read_dir(&engine.syntheses).expect("the folder").count(), 0);
}

#[tokio::test]
async fn two_lines_made_at_once_each_hold_their_own_alert() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Held(ENOUGH), ALERTS, ENCODES).await;
  let mut events = engine.events.listen();
  let mut lines = vec![];

  for name in ["done", "question"] {
    let (status, briefing) = engine.ask(json!([{ "sound": name, "at": 0 }])).await;

    assert_eq!(status, StatusCode::CREATED, "{briefing}");
    lines.push((name, briefing));
  }

  // Both are being heard before either is given its rest.
  for _ in &lines {
    heard_event(&mut events, "briefing.sounding").await;
  }

  let mut growing = vec![];

  for (_, briefing) in &lines {
    let mut stream = engine.sound(briefing).await.into_body().into_data_stream();
    let first = stream.next().await.expect("the first sound").expect("bytes").to_vec();

    growing.push((first, stream));
  }

  engine.api.gate.add_permits(lines.len());

  for ((name, briefing), (mut read, mut stream)) in lines.into_iter().zip(growing) {
    while let Some(bytes) = stream.next().await {
      read.extend_from_slice(&bytes.expect("the sound goes on"));
    }

    let over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")).await;
    let speech = said(WRITTEN);
    let alert = Alert::read(&engine.folder.join(format!("{name}.wav"))).expect("the alert reads");

    assert_eq!(over["state"], "done", "{name}: {over}");
    assert_joined(&engine.handed(&over), &[alert.beside(&speech), speech]);
    assert_eq!(samples_of(&read[44..]), engine.handed(&over), "{name}");
  }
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
async fn an_alert_inside_an_abbreviation_of_the_written_words_is_left_out() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
  let line = json!({ "voiceName": "voice-api", "text": "U.S. 시장", "language": "ko", "chatId": -500,
                     "kind": "speech", "alerts": [{ "sound": "done", "at": 2 }] });
  let over = engine.over(call(&engine.routes, "POST", "/briefings", Some(line)).await).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(engine.asked(), [("U.S. 시장".to_owned(), "opus".to_owned())]);
}

#[tokio::test]
async fn signs_alone_are_said_with_the_words_after_them_and_the_alerts_of_both_before_them() {
  let (done, question) = ("done", "question");

  for (spoken, alerts, before, last) in [
    ("… 안녕", vec![(question, 1), (done, 2)], None, "… 안녕"),
    ("… 안녕", vec![(question, 0), (done, 2)], None, "… 안녕"),
    ("(참고) 끝", vec![(done, 1)], None, "(참고) 끝"),
    ("네. … 다음", vec![(question, 3), (done, 5)], Some("네."), "… 다음"),
  ] {
    let scratch = Scratch::new().await;
    let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
    let asked = alerts.iter().map(|(name, at)| json!({ "sound": name, "at": at })).collect::<Vec<_>>();
    let over = engine.over(engine.ask_said(json!(spoken), json!(asked)).await).await;
    let speech = said(last);
    let sounds = alerts.iter().map(|(name, _)| {
      Alert::read(&engine.folder.join(format!("{name}.wav")))
        .expect("the alert reads")
        .beside(&speech)
    });
    let line = before.map(said).into_iter().chain(sounds).chain([speech.clone()]).collect::<Vec<_>>();

    assert_eq!(over["state"], "done", "{over}");
    assert_eq!(
      engine.asked(),
      before
        .into_iter()
        .chain([last])
        .map(|words| (words.to_owned(), "pcm".to_owned()))
        .collect::<Vec<_>>()
    );
    assert_joined(&engine.handed(&over), &line);
  }
}

#[tokio::test]
async fn a_line_of_signs_alone_is_said_without_its_alerts() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
  let alerts = json!([{ "sound": "done", "at": 0 }]);
  let over = engine.over(engine.ask_said(json!("…"), alerts).await).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(engine.asked(), [("…".to_owned(), "opus".to_owned())]);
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
  for (samples, encoder) in [
    (Samples::Refused, ENCODES),
    (Samples::Empty, ENCODES),
    (Samples::BrokenOff(1), ENCODES),
    (Samples::Spoken, ENCODES_NOTHING),
  ] {
    let scratch = Scratch::new().await;
    let engine = Engine::new(&scratch, samples, ALERTS, encoder).await;
    let over = engine.spoken(both()).await;

    assert_eq!(over["state"], "done", "{samples:?}: {over}");
    assert_eq!(engine.asked().last(), Some(&asked_whole()), "{samples:?}");
    assert_eq!(engine.kept(&over).await, sound(), "{samples:?}");
  }
}

const OTHER_FORMS: [Form; 17] = [
  // An MPEG-1 Layer III frame's head: 128 kbit/s at 44.1 kHz.
  form(&[b"\xff\xfb\x90\x64"]),
  form(&[b"ID3\x04\x00\x00\x00\x00\x00\x00"]),
  form(&[b"fLaC\x00\x00\x00\x22"]),
  form(&[b"OggS\x00\x02"]),
  form(&[b"Og", b"gS\x00\x02"]),
  form(&[b"RI", b"FF\x24\x00\x00\x00WAVE"]),
  // An ADTS frame's head: AAC-LC at 24 kHz, one channel.
  form(&[b"\xff\xf1\x58\x40\x15\x5f\xfc"]),
  // The same marked an original, and with all four of its marks set.
  form(&[b"\xff\xf1\x58\x60\x15\x5f\xfc"]),
  form(&[b"\xff\xf1\x58\x7c\x15\x5f\xfc"]),
  // The same in two channels, with all four of its marks set.
  form(&[b"\xff\xf1\x58\xbc\x15\x5f\xfc"]),
  form(&[b"\x00\x00\x00\x1cftypM4A "]),
  form(&[b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01"]),
  form(&[br#"{"error":{"message":"no such voice"}}"#]),
  form(&[b"{\n\t\"error\": ", b"\"no such voice\"\n}"]),
  // The sixteenth byte cuts a letter in two.
  form(&["이런 말은 못 합니다.".as_bytes()]),
  Form {
    kind: Some("Audio/MPEG; rate=24000"),
    opening: &[],
  },
  Form {
    kind: Some("application/json"),
    opening: &[],
  },
];

const fn form(opening: &'static [&'static [u8]]) -> Form {
  Form {
    kind: None,
    opening,
  }
}

#[tokio::test]
async fn an_answer_in_another_form_than_bare_samples_is_never_heard() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
  let whole = vec![asked_part(FIRST), asked_whole()];
  let gone_on = vec![asked_part(FIRST), asked_part(SECOND), asked_part(SECOND)];
  let forms = OTHER_FORMS
    .into_iter()
    .flat_map(|form| [(Samples::Other(1, form), &whole), (Samples::Other(2, form), &gone_on)]);
  let mut heard = vec![];

  for (samples, asked) in forms.chain([(Samples::Said("no voice"), &whole)]) {
    engine.answers(samples);

    let over = engine.spoken(both()).await;

    if over["state"] != "done" || engine.asked() != *asked {
      heard.push(samples);
    }
  }

  assert!(heard.is_empty(), "{heard:#?}");
}

const HELD_OPEN: [Form; 6] = [
  Form {
    kind: Some("application/json"),
    opening: &[],
  },
  Form {
    kind: Some("application/json"),
    opening: &[b"{}"],
  },
  form(&[br#"{"error":{"message":"no such voice"}}"#]),
  form(&[b"no such voice", b" x", b"yz"]),
  // The sixteenth byte cuts a letter in two.
  form(&["이런 말은 못 합니다.".as_bytes()]),
  form(&[b"\xff\xf1\x58\x40\x15\x5f\xfc\x01\x02\x03\x04\x05\x06\x07\x08\x09"]),
];

#[tokio::test]
async fn an_answer_in_another_form_is_told_while_its_call_stands_open() {
  let scratch = Scratch::new().await;
  // A clock never moved, so nothing here is told by its running out.
  let engine = Engine::on(&scratch, Samples::Spoken, ALERTS, ENCODES, policy_on(&HandClock::new())).await;
  let whole = vec![asked_part(FIRST), asked_whole()];
  let gone_on = vec![asked_part(FIRST), asked_part(SECOND), asked_part(SECOND)];

  for form in HELD_OPEN {
    for (part, asked) in [(1, &whole), (2, &gone_on)] {
      engine.answers(Samples::Unended(part, form));

      let over = engine.spoken(both()).await;

      assert_eq!(over["state"], "done", "{part} {form:?}: {over}");
      assert_eq!(engine.asked(), *asked, "{part} {form:?}");
    }
  }
}

#[tokio::test]
async fn speech_that_opens_near_silence_or_much_as_a_sound_file_does_is_joined_with_its_alerts() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;

  for first in [
    &[-1, 0][..],
    &[0; 16],
    &[1; 16],
    // The first three bytes of an ADTS frame.
    &[-3_585, -3_496],
    // All but the last byte of an MP4's `ftyp`, and of WebM's mark.
    &[0, 0x1c00, 0x7466, 0x7179],
    &[0x451a, -0x5d21],
  ] {
    engine.answers(Samples::Opening(first));

    let over = engine.spoken(json!([{ "sound": "done", "at": 0 }])).await;
    let speech = opening(first, WRITTEN);
    let alert = Alert::read(&engine.folder.join("done.wav")).expect("the alert reads").beside(&speech);

    assert_eq!(over["state"], "done", "{first:?}: {over}");
    assert_joined(&engine.handed(&over), &[alert, speech]);
  }
}

#[tokio::test]
async fn a_first_part_that_ends_or_breaks_off_before_a_word_could_be_heard_leaves_the_line_said_whole() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
  let at = WRITTEN.chars().count() - SECOND.chars().count();
  let mut wrong = vec![];

  for samples in [
    Samples::Only(1, &[0x80]),
    Samples::Only(1, &[0x01; 15]),
    Samples::Cut(1, 20),
    Samples::Cut(1, 2_000),
  ] {
    engine.answers(samples);

    // No alert opens the line, so its sound begins with the first part's own.
    let over = engine.spoken(json!([{ "sound": "question", "at": at }])).await;

    if over["state"] != "done" || engine.asked() != [asked_part(FIRST), asked_whole()] {
      wrong.push((samples, over["state"].clone(), engine.asked()));
    }
  }

  assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test]
async fn a_second_part_that_ends_or_breaks_off_before_a_word_could_be_heard_is_asked_again_in_the_same_sound()
 {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Spoken, ALERTS, ENCODES).await;
  let mut wrong = vec![];

  for samples in [
    Samples::Only(2, &[0x80]),
    Samples::Only(2, &[0x01; 15]),
    Samples::Cut(2, 20),
    Samples::Cut(2, 2_000),
  ] {
    engine.answers(samples);

    let over = engine.spoken(both()).await;

    if over["state"] != "done"
      || engine.asked() != [asked_part(FIRST), asked_part(SECOND), asked_part(SECOND)]
    {
      wrong.push((samples, over["state"].clone(), engine.asked()));

      continue;
    }

    let (first, second) = (said(FIRST), said(SECOND));
    let alert = Alert::read(&engine.folder.join("done.wav")).expect("the alert reads").beside(&first);

    assert_joined(&engine.handed(&over), &[alert, first, second]);
  }

  assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test]
async fn a_speech_api_that_breaks_off_a_part_being_heard_fails_the_line() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::BrokenOff(PAST_A_SECOND), ALERTS, ENCODES).await;
  let over = engine.spoken(both()).await;

  assert_eq!(over["state"], "failed", "{over}");
  assert_eq!(engine.asked().len(), 1);
}

/// The policy's own clocks, counted on `hand`.
fn policy_on(hand: &Arc<HandClock>) -> Clocks {
  Clocks {
    clock: Arc::clone(hand) as Arc<dyn Clock>,
    ..Clocks::default()
  }
}

#[tokio::test]
async fn a_part_that_comes_late_is_waited_for_and_keeps_its_alerts() {
  for (samples, parts, gates) in
    [(Samples::SecondHeld, 2, 1), (Samples::Held(1), 1, 2), (Samples::Trickled, 1, 2)]
  {
    let scratch = Scratch::new().await;
    let hand = HandClock::new();
    let engine = Engine::on(&scratch, samples, ALERTS, ENCODES, policy_on(&hand)).await;
    let (status, briefing) = engine.ask(both()).await;

    assert_eq!(status, StatusCode::CREATED, "{briefing}");

    engine.asked_for(parts).await;

    // Moved more than once, since when the engine begins to wait for a piece is not told.
    for _ in 0..5 {
      hand.advance(Duration::from_secs(31));
      tokio::time::sleep(Duration::from_millis(10)).await;
    }

    engine.api.gate.add_permits(gates);

    let over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")).await;

    assert_eq!(over["state"], "done", "{samples:?}: {over}");
    assert_eq!(
      engine.asked(),
      [(FIRST.to_owned(), "pcm".to_owned()), (SECOND.to_owned(), "pcm".to_owned())],
      "{samples:?}"
    );
  }
}

#[tokio::test]
async fn a_part_that_never_begins_leaves_the_line_said_without_its_alerts_once_the_clock_runs_out() {
  for samples in [Samples::Silent, Samples::Held(1)] {
    let scratch = Scratch::new().await;
    let hand = HandClock::new();
    let engine = Engine::on(&scratch, samples, ALERTS, ENCODES, policy_on(&hand)).await;
    let (status, briefing) = engine.ask(both()).await;

    assert_eq!(status, StatusCode::CREATED, "{briefing}");

    // Moved only while bare samples are what was asked last, a tenth of the clock at a time, so the call of the whole
    // line after them keeps its own.
    let moving = async {
      for _ in 0..1_000 {
        if engine.asked().last().is_some_and(|(_, format)| format == "pcm") {
          hand.advance(Clocks::default().speech_answer / 10);
        }

        tokio::time::sleep(Duration::from_millis(10)).await;
      }
    };
    let over = tokio::select! {
      over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")) => over,
      () = moving => panic!("{samples:?}: the line never ended"),
    };

    assert_eq!(over["state"], "done", "{samples:?}: {over}");
    assert_eq!(engine.asked(), [(FIRST.to_owned(), "pcm".to_owned()), asked_whole()], "{samples:?}");
  }
}

#[tokio::test]
async fn a_listener_hears_the_rest_of_a_line_whose_second_part_cannot_be_had() {
  let scratch = Scratch::new().await;
  let hand = HandClock::new();
  let engine = Engine::on(&scratch, Samples::Spoken, ALERTS, ENCODES, policy_on(&hand)).await;
  let mut events = engine.events.listen();
  let gated = [Samples::SecondRefused, Samples::SecondEmpty];
  let ungated = [Samples::SecondSilent, Samples::Other(2, form(&[b"RIFF\x24\x00\x00\x00WAVE"]))];

  for samples in gated.into_iter().chain(ungated) {
    engine.answers(samples);

    let (status, briefing) = engine.ask(both()).await;

    assert_eq!(status, StatusCode::CREATED, "{briefing}");
    heard_event(&mut events, "briefing.sounding").await;

    let mut growing = engine.sound(&briefing).await.into_body().into_data_stream();
    let mut read = growing.next().await.expect("the first sound").expect("bytes").to_vec();

    engine.asked_for(2).await;

    match samples {
      Samples::SecondRefused | Samples::SecondEmpty => engine.api.gate.add_permits(1),
      Samples::SecondSilent => hand.advance(Clocks::default().speech_answer),
      _ => {}
    }

    while let Some(bytes) = growing.next().await {
      read.extend_from_slice(&bytes.unwrap_or_else(|why| panic!("{samples:?}: the reader is cut: {why}")));
    }

    let over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")).await;
    let (first, second) = (said(FIRST), said(SECOND));
    let alert = Alert::read(&engine.folder.join("done.wav")).expect("the alert reads").beside(&first);

    assert_eq!(over["state"], "done", "{samples:?}: {over}");
    assert_eq!(
      engine.asked(),
      [asked_part(FIRST), asked_part(SECOND), asked_part(SECOND)],
      "{samples:?}"
    );
    assert_joined(&engine.handed(&over), &[alert, first, second]);
    assert_eq!(samples_of(&read[44..]), engine.handed(&over), "{samples:?}");
    told_sounding_no_more(&mut events).await;
  }
}

#[tokio::test]
async fn the_words_from_a_part_that_cannot_be_had_to_the_end_are_asked_as_one() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::SecondRefused, ALERTS, ENCODES).await;
  let alerts = json!([{ "sound": "question", "at": 3 }, { "sound": "done", "at": 8 }]);

  engine.api.gate.add_permits(1);

  let over = engine.over(engine.ask_said(json!("네. 좋아요. 끝"), alerts).await).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(engine.asked(), ["네.", "좋아요.", "좋아요. 끝"].map(asked_part));
  assert_joined(&engine.handed(&over), &[said("네."), said("좋아요. 끝")]);
}

#[tokio::test]
async fn a_line_made_again_midway_cuts_its_listener_who_reads_the_whole_sound_anew() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::LaterRefused, ALERTS, ENCODES).await;
  let mut events = engine.events.listen();
  let (status, briefing) = engine.ask(both()).await;
  let id = briefing["id"].as_i64().expect("an id");
  let state = async || call(&engine.routes, "GET", &format!("/briefings/{id}"), None).await.1;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");
  heard_event(&mut events, "briefing.sounding").await;

  let growing = engine.sound(&briefing).await;

  assert_eq!(growing.status(), StatusCode::OK);

  let mut growing = growing.into_body().into_data_stream();

  assert!(growing.next().await.expect("the first sound").is_ok());
  // The second part and then the rest of the line, each refused.
  engine.api.gate.add_permits(2);

  loop {
    let piece = growing.next().await.expect("the sound is cut before it ends");

    if piece.is_err() {
      break;
    }
  }

  assert_eq!(state().await["state"], "speaking", "the line is being made again");
  assert_eq!(engine.sound(&briefing).await.status(), StatusCode::NOT_FOUND);

  engine.api.gate.add_permits(1);

  let over = ended(&engine.routes, id).await;

  assert_eq!(over["state"], "done", "{over}");
  assert_eq!(
    engine.asked(),
    [asked_part(FIRST), asked_part(SECOND), asked_part(SECOND), asked_whole()]
  );
  assert_eq!(engine.kept(&over).await, sound());
  told_sounding_no_more(&mut events).await;
}

#[tokio::test]
async fn a_listener_hears_the_whole_line_whose_encoder_fails_and_is_not_cut() {
  let scratch = Scratch::new().await;
  let engine = Engine::new(&scratch, Samples::Held(ENOUGH), ALERTS, ENCODES_NOTHING).await;
  let mut events = engine.events.listen();
  let (status, briefing) = engine.ask(both()).await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");
  heard_event(&mut events, "briefing.sounding").await;

  let mut growing = engine.sound(&briefing).await.into_body().into_data_stream();
  let mut read = growing.next().await.expect("the first sound").expect("bytes").to_vec();

  // Each part's rest, sent only once the line is being read.
  engine.api.gate.add_permits(2);

  while let Some(bytes) = growing.next().await {
    read.extend_from_slice(&bytes.expect("the reader is not cut"));
  }

  let over = ended(&engine.routes, briefing["id"].as_i64().expect("an id")).await;
  let alert = |name: &str| Alert::read(&engine.folder.join(name)).expect("the alert reads");
  let (first, second) = (said(FIRST), said(SECOND));
  let line = [
    alert("done.wav").beside(&first),
    first.clone(),
    alert("question.wav").beside(&first),
    second,
  ];

  assert_eq!(over["state"], "done", "{over}");
  assert_joined(&samples_of(&read[44..]), &line);
  assert_eq!(engine.asked(), [asked_part(FIRST), asked_part(SECOND), asked_whole()]);
  assert_eq!(engine.kept(&over).await, sound());
  told_sounding_no_more(&mut events).await;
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
