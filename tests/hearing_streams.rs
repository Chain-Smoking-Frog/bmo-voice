//! The socket a live talk is heard over (`docs/boundary-api.md`, 「Spoken talk」): parts opened and ended by who speaks,
//! the words so far while one is said, a pause ended by what it sounds like or by its length, and who may open one.
//! A sound here says who speaks by its amplitude, which the stand-in diarizer reads.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use bmo_voice::context::Context;
use bmo_voice::http::{Served, router};
use bmo_voice::speech::live_models::{CLASSES, Ears, FRAME_SAMPLES, LiveEars, VOICES};
use bmo_voice::speech::turn::{Judge, Turns};
use bmo_voice::store::voices;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use super::briefings::TOKEN;
use super::demands::{self, Answer};
use super::scratch::Scratch;
use super::speech_api::{Server, served_on_nodes, speech_server, until};
use super::speech_services::engine;
use super::support::lay_onnx_runtime;
use super::voiceprints::{KEY, keyed};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const STREAM: &str = "/hearing-streams?language=ko&talk=7-1&silenceMs=300&patienceMs=1200";

/// Judges every pause `probability`, once `open` lets it.
#[derive(Debug)]
struct Stub {
  probability: f32,
  open: Semaphore,
  asked: Mutex<u32>,
}

impl Judge for Stub {
  fn judge(&self, _file: PathBuf, _samples: Vec<f32>) -> BoxFuture<'_, Result<f32, String>> {
    Box::pin(async move {
      *self.asked.lock().unwrap() += 1;
      drop(self.open.acquire().await.expect("the judge stands"));

      Ok(self.probability)
    })
  }
}

fn stub(probability: f32, open: bool) -> Arc<Stub> {
  Arc::new(Stub {
    probability,
    open: Semaphore::new(usize::from(open)),
    asked: Mutex::new(0),
  })
}

async fn serve(router: Router) -> SocketAddr {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

async fn open(at: SocketAddr, path: &str, token: &str, person: Option<&str>) -> Result<Socket, u16> {
  let mut request = format!("ws://{at}{path}").into_client_request().expect("a request");
  let headers = request.headers_mut();

  headers.insert("authorization", format!("Bearer {token}").parse().expect("a header"));

  if let Some(person) = person {
    headers.insert("owner-key", person.parse().expect("a header"));
  }

  match connect_async(request).await {
    Ok((socket, _)) => Ok(socket),
    Err(Error::Http(answer)) => Err(answer.status().as_u16()),
    Err(why) => panic!("{why}"),
  }
}

const NOBODY: i16 = 0;
// The two speakers' prints are as unlike as prints can be: the test speaker model answers a sound's first samples.
const FIRST: i16 = 1_000;
const SECOND: i16 = -1_000;
const BOTH: i16 = 3_000;
const DOG: i16 = 2_000;

/// Hears the first speaker in the first channel and the second in the second, by amplitude.
#[derive(Debug)]
struct Amplitudes;

impl Ears for Amplitudes {
  fn voices(
    &self,
    _file: PathBuf,
    samples: Vec<f32>,
  ) -> BoxFuture<'_, Result<Vec<[bool; VOICES]>, String>> {
    Box::pin(async move {
      Ok(
        samples
          .chunks(FRAME_SAMPLES)
          .map(|frame| {
            let said = (frame[0] * 32_768.0) as i16;

            std::array::from_fn(|channel| match channel {
              0 => said == FIRST || said == BOTH,
              1 => said == SECOND || said == BOTH,
              _ => false,
            })
          })
          .collect(),
      )
    })
  }

  fn sounds(&self, _file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<f32>, String>> {
    Box::pin(async move {
      let mut probabilities = vec![0.0; CLASSES];

      if samples.iter().any(|&sample| (sample * 32_768.0) as i16 == DOG) {
        probabilities[74] = 0.9;
      }

      Ok(probabilities)
    })
  }
}

// The speaker model the test model and the diarizer a file the stand-in never reads.
fn place_models(context: &Context) {
  lay_onnx_runtime();

  let speaker = context.settings.speaker_model_file();
  let diarizer = context.settings.diarizer_file();

  let sounds = context.settings.sounds_file();

  for file in [&speaker, &diarizer, &sounds] {
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("the folder is made");
  }

  std::fs::write(diarizer, "a stand-in").expect("the file is placed");
  std::fs::write(sounds, "a stand-in").expect("the file is placed");
  std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/speaker-first-samples.onnx"), speaker)
    .expect("the model is placed");
}

/// `ms` of sound saying `who` speaks, sent whole.
async fn sound(socket: &mut Socket, ms: usize, who: i16) {
  let samples: Vec<u8> = std::iter::repeat_n(who.to_le_bytes(), ms * 16).flatten().collect();

  socket.send(Message::binary(samples)).await.expect("the sound goes");
}

async fn tell(socket: &mut Socket, kind: &str) {
  socket.send(Message::text(json!({ "type": kind }).to_string())).await.expect("it goes");
}

async fn event(socket: &mut Socket) -> Value {
  let read = async {
    loop {
      let message = socket.next().await.expect("the socket stands").expect("a message");

      if let Message::Text(said) = message {
        return serde_json::from_str(&said).expect("an event");
      }
    }
  };

  tokio::time::timeout(Duration::from_secs(20), read).await.expect("an event comes")
}

/// Every event up to the one that tells nobody speaks any more.
async fn until_silent(socket: &mut Socket) -> Vec<Value> {
  let mut events = Vec::new();

  loop {
    events.push(event(socket).await);

    if events.last() == Some(&json!({ "type": "speaking", "on": false })) {
      return events;
    }
  }
}

fn of<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
  events.iter().filter(|event| event["type"] == kind).collect()
}

/// The next event of the kind `kind`, those of other kinds passed over.
async fn next(socket: &mut Socket, kind: &str) -> Value {
  loop {
    let event = event(socket).await;

    if event["type"] == kind {
      return event;
    }
  }
}

// The samples of each WAV the speech server was handed, and its query.
fn heard(server: &Server) -> Vec<(usize, String)> {
  server
    .heard
    .lock()
    .unwrap()
    .iter()
    .map(|(_, query, sound)| ((sound.len() - 44) / 2, query.clone()))
    .collect()
}

struct Stand {
  server: Arc<Server>,
  master: Arc<demands::Stand>,
  engine: SocketAddr,
  _node: Arc<super::speech_api::ShellNode>,
}

/// The stand-in ears behind a gate, keeping the frames of each hearing asked.
#[derive(Clone, Debug)]
struct Slow {
  open: Arc<Semaphore>,
  asked: Arc<Mutex<Vec<usize>>>,
}

impl Ears for Slow {
  fn voices(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<[bool; VOICES]>, String>> {
    Box::pin(async move {
      self.asked.lock().unwrap().push(samples.len() / FRAME_SAMPLES);
      self.open.acquire().await.expect("the ears stand").forget();
      Amplitudes.voices(file, samples).await
    })
  }

  fn sounds(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<f32>, String>> {
    Amplitudes.sounds(file, samples)
  }
}

// The engine with the stand-in ears, speech server and `judge`.
async fn stand(scratch: &Scratch, judge: Arc<Stub>) -> Stand {
  stand_hearing(scratch, judge, Arc::new(Amplitudes)).await
}

async fn stand_hearing(scratch: &Scratch, judge: Arc<Stub>, ears: Arc<dyn Ears>) -> Stand {
  let server = Arc::new(Server::default());
  let at = speech_server(Arc::clone(&server)).await;
  let (master, road) = demands::master(Answer::Granted, vec![]).await;
  let (served, node) = served_on_nodes(scratch, at, Some(road), &[]).await;
  // Voices are named only where their prints can be read.
  let mut served = keyed(served, Some(KEY), false);
  let context = Arc::get_mut(&mut served.context).expect("nothing else holds it yet");

  context.ears = LiveEars(ears);
  context.turns = Turns(judge);
  place_models(context);
  voices::seed_names(&context.db, &voices::seeds(), 0)
    .await
    .expect("the names are seeded");

  Stand {
    server,
    master,
    engine: serve(router(served)).await,
    _node: node,
  }
}

#[tokio::test]
async fn a_voice_opens_a_part_and_a_pause_judged_finished_ends_it() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  // Text says nothing the sound does not.
  tell(&mut socket, "pause").await;
  sound(&mut socket, 400, FIRST).await;
  assert_eq!(event(&mut socket).await, json!({ "type": "speaking", "on": true }));

  // The first two hearings of a part hear it afresh, the next goes on from its words.
  let partial = next(&mut socket, "partial").await;

  assert_eq!(
    (&partial["text"], &partial["speaker"]["number"]),
    (&json!("heard"), &json!(1)),
    "{partial}"
  );
  assert!(partial["speaker"]["utterance"].is_null(), "{partial}");

  for _ in 0..2 {
    sound(&mut socket, 400, FIRST).await;
    assert_eq!(next(&mut socket, "partial").await["text"], "heard");
  }

  let asked = heard(&stand.server);

  assert_eq!(asked.len(), 3, "{asked:?}");
  assert!(!asked[0].1.contains("prefix") && !asked[1].1.contains("prefix"), "{asked:?}");
  assert!(asked[2].1.contains("prefix=heard"), "{asked:?}");

  sound(&mut socket, 400, NOBODY).await;

  let events = until_silent(&mut socket).await;
  // Nobody speaks only once the part has been told.
  let part = &events[events.len() - 2];

  assert_eq!(part["type"], "part", "{events:?}");
  // Cut in the middle of the 400 ms the voice had stopped for.
  assert_eq!(
    (&part["from"], &part["to"], &part["more"]),
    (&json!(0), &json!(22_400), &json!(false)),
    "{part}"
  );
  assert_eq!(part["text"], "heard");
  assert!(part["quietMs"].as_u64().is_some_and(|quiet| quiet >= 400), "{part}");
  assert!(part.get("afterMs").is_none(), "{part}");
  assert_eq!(part["timings"]["node"], "node-a", "{part}");
  assert_eq!(stand.master.asked.lock().unwrap().len(), 1, "one card holds the whole talk");
  assert!(stand.master.given.lock().unwrap().is_empty(), "the card is held between hearings");

  drop(socket);
  until("the card went back with the socket", async || {
    !stand.master.given.lock().unwrap().is_empty()
  })
  .await;
}

#[tokio::test]
async fn a_part_ends_where_its_voice_stops_while_another_goes_on_in_a_part_of_its_own() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.1, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 800, FIRST).await;
  sound(&mut socket, 800, BOTH).await;
  sound(&mut socket, 800, SECOND).await;
  sound(&mut socket, 1_200, NOBODY).await;

  let events = until_silent(&mut socket).await;
  let parts = of(&events, "part");

  assert_eq!(of(&events, "speaking").len(), 2, "speech goes on from one part to the next: {events:?}");
  assert_eq!(parts.len(), 2, "{events:?}");
  assert_eq!((&parts[0]["from"], &parts[0]["to"]), (&json!(0), &json!(25_600)), "{}", parts[0]);
  assert_eq!((&parts[1]["from"], &parts[1]["to"]), (&json!(25_600), &json!(48_000)), "{}", parts[1]);
  // Another voice speaking on says nothing of whether this one had finished.
  assert_eq!(parts[0]["more"], false);
  // Each voice keeps its own number in the talk, and is nobody's until someone is registered.
  let spoke = |part: &Value| (part["speaker"]["number"].clone(), part["speaker"]["unknown"].clone());

  assert_eq!(
    (spoke(parts[0]), spoke(parts[1])),
    ((json!(1), json!(1)), (json!(2), json!(2))),
    "{events:?}"
  );
  assert_eq!(parts[1]["afterMs"], 0);
  assert!(parts[1]["id"].as_i64() > parts[0]["id"].as_i64());

  // The first part is heard anew from its own sound, not on from the words heard while it was said.
  let asked = heard(&stand.server);

  assert!(
    asked.iter().any(|(samples, query)| *samples == 25_600 && !query.contains("prefix")),
    "{asked:?}"
  );
}

#[tokio::test]
async fn unbroken_speech_heard_as_another_voice_for_a_moment_stays_one_part() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.1, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 1_200, FIRST).await;
  sound(&mut socket, 400, SECOND).await;
  sound(&mut socket, 1_200, FIRST).await;
  sound(&mut socket, 1_200, NOBODY).await;

  let events = until_silent(&mut socket).await;
  let parts = of(&events, "part");

  assert_eq!(parts.len(), 1, "{events:?}");
  assert!(parts[0]["to"].as_u64() >= Some(44_800), "{}", parts[0]);
  assert_eq!(parts[0]["speaker"]["number"], 1);
}

#[tokio::test]
async fn another_voice_going_on_without_a_break_gets_a_part_of_its_own() {
  // Too short to cut speech that goes on, so parted at the pause; then long enough to cut while it is said.
  for (said, quiet) in [(800, 1_200), (1_600, 0)] {
    let scratch = Scratch::new().await;
    let stand = stand(&scratch, stub(0.1, true)).await;
    let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

    sound(&mut socket, 1_200, FIRST).await;
    sound(&mut socket, said, SECOND).await;
    sound(&mut socket, quiet, NOBODY).await;

    let first = next(&mut socket, "part").await;

    assert_eq!((&first["from"], &first["to"]), (&json!(0), &json!(19_200)), "{said} {first}");
    assert_eq!(first["speaker"]["number"], 1, "{said} {first}");

    sound(&mut socket, 1_200, NOBODY).await;

    let second = next(&mut socket, "part").await;

    assert_eq!(second["from"], 19_200, "{said} {second}");
    assert_eq!(second["speaker"]["number"], 2, "{said} {second}");
  }
}

// The names a hearing's query asked the speech server to listen for.
fn names_of(query: &str) -> Option<String> {
  let url = reqwest::Url::parse(&format!("http://server/?{query}")).expect("a query");

  url.query_pairs().find(|(name, _)| name == "names").map(|(_, said)| said.into_owned())
}

#[tokio::test]
async fn a_talks_names_reach_the_speech_server_as_its_language_says_them() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let bmo = voices::seeds()
    .into_iter()
    .find(|name| name.written == "BMO")
    .expect("a seeded name")
    .ko;
  let given = format!("{STREAM}&names=BMO,{bmo},one,two,three,four");
  let path = reqwest::Url::parse(&format!("ws://server{given}")).expect("a path");
  let path = format!("{}?{}", path.path(), path.query().expect("a query"));
  let mut socket = open(stand.engine, &path, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  next(&mut socket, "partial").await;
  sound(&mut socket, 400, NOBODY).await;
  next(&mut socket, "part").await;

  let asked = heard(&stand.server);
  let listened = format!("{bmo},one,two,three");

  assert!(!asked.is_empty());
  assert!(
    asked.iter().all(|(_, query)| names_of(query).as_deref() == Some(listened.as_str())),
    "{asked:?}"
  );
}

#[tokio::test]
async fn a_speech_server_that_takes_no_names_still_hears_the_part() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;

  stand.server.takes_no_names.store(true, Ordering::SeqCst);

  let mut socket = open(stand.engine, &format!("{STREAM}&names=one"), TOKEN, None)
    .await
    .expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;

  assert_eq!(next(&mut socket, "part").await["text"], "heard");

  let asked = heard(&stand.server);

  assert!(asked.iter().any(|(_, query)| names_of(query).is_none()), "{asked:?}");
}

#[tokio::test]
async fn sound_nobody_speaks_in_is_heard_by_no_transcriber_and_is_told_quiet() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 8_400, NOBODY).await;

  // Five seconds of it at least, and short of the three a sound still to be told may begin in.
  let quiet = event(&mut socket).await;

  assert_eq!(quiet["type"], "quiet", "{quiet}");
  assert!(quiet["to"].as_u64().is_some_and(|to| (80_000..=86_400).contains(&to)), "{quiet}");
  assert!(heard(&stand.server).is_empty());
}

#[tokio::test]
async fn a_sound_nobody_speaks_is_told_once_and_nothing_is_quiet_past_where_it_began() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, stub(0.95, true)).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 8_000, NOBODY).await;
  sound(&mut socket, 4_000, DOG).await;
  sound(&mut socket, 12_000, NOBODY).await;

  let mut events = Vec::new();

  // The quiet that reaches past the barking comes after it was told.
  while events
    .last()
    .is_none_or(|event: &Value| event["to"].as_u64() < Some(256_000) || event["type"] != "quiet")
  {
    events.push(event(&mut socket).await);
  }

  let told = of(&events, "sound");

  assert_eq!(told.len(), 1, "{events:?}");
  assert_eq!(told[0]["sounds"][0]["code"], "dog", "{events:?}");
  assert!(told[0]["beganMs"].as_u64() > told[0]["quietMs"].as_u64(), "{events:?}");

  let from = told[0]["from"].as_u64().expect("a place");
  let at = events.iter().position(|event| event["type"] == "sound").expect("told");

  // The barking begins at 128000, and what is asked about reaches three seconds back from it.
  assert!((80_000..=128_000).contains(&from), "{events:?}");
  assert!(events[..at].iter().all(|event| event["to"].as_u64() <= Some(from)), "{events:?}");
  assert!(heard(&stand.server).is_empty());
}

#[tokio::test]
async fn a_judgement_of_a_pause_the_speaker_ended_cuts_nothing() {
  let scratch = Scratch::new().await;
  let judge = stub(0.95, false);
  let stand = stand(&scratch, judge.clone()).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;
  until("the pause is judged", async || *judge.asked.lock().unwrap() == 1).await;
  sound(&mut socket, 400, FIRST).await;
  until("the speech after the pause is heard", async || {
    heard(&stand.server).iter().any(|(samples, _)| *samples == 19_200)
  })
  .await;
  judge.open.add_permits(1);
  sound(&mut socket, 400, NOBODY).await;

  let part = next(&mut socket, "part").await;

  // The second pause's own cut, not the first's.
  assert_eq!((&part["from"], &part["to"]), (&json!(0), &json!(22_400)), "{part}");
}

#[tokio::test]
async fn a_talk_is_refused_before_the_upgrade_where_the_diarizer_is_missing() {
  let scratch = Scratch::new().await;
  let at = speech_server(Arc::new(Server::default())).await;
  let (_master, road) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(&scratch, at, Some(road), &[]).await;

  place_models(&served.context);
  std::fs::remove_file(served.context.settings.diarizer_file()).expect("the diarizer is taken away");

  let engine = serve(router(served)).await;

  assert_eq!(open(engine, STREAM, TOKEN, None).await.err(), Some(500));
}

#[tokio::test]
async fn a_socket_opens_only_for_the_token_and_a_service_the_person_may_use_and_a_service_hears_whole_parts()
 {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let own = engine
    .register(
      Some("7"),
      json!({ "kind": "hearing", "provider": "both", "label": "mine", "address": "https://api.example.com/",
              "model": "model-h" }),
    )
    .await;
  let mut context = (*engine.context).clone();

  context.ears = LiveEars(Arc::new(Amplitudes));
  place_models(&context);

  let served = Served {
    context: Arc::new(context),
    ..engine.served.clone()
  };
  let at = serve(router(served)).await;
  let path = format!("{STREAM}&service={own}");

  assert_eq!(open(at, &path, "", Some("7")).await.err(), Some(401));
  assert_eq!(open(at, &path, TOKEN, Some("8")).await.err(), Some(409));
  assert_eq!(
    open(at, &STREAM.replace("patienceMs=1200", "patienceMs=100"), TOKEN, None).await.err(),
    Some(400)
  );

  let mut socket = open(at, &path, TOKEN, Some("7")).await.expect("its owner opens it");

  sound(&mut socket, 400, FIRST).await;
  sound(&mut socket, 400, NOBODY).await;
  // With the service's own judge and no model installed, only the patience ends a part.
  assert_eq!(next(&mut socket, "failed").await["code"], "turn-unjudged");
  sound(&mut socket, 800, NOBODY).await;

  let events = until_silent(&mut socket).await;

  assert!(of(&events, "partial").is_empty(), "{events:?}");

  let part = of(&events, "part")[0];

  assert_eq!((&part["text"], &part["more"]), (&json!("model-h no key"), &json!(false)), "{part}");
  assert_eq!(part["timings"]["service"], own, "{part}");
}

#[tokio::test]
async fn a_slow_diarizer_takes_more_of_the_sound_that_waited_in_one_hearing() {
  let scratch = Scratch::new().await;
  let ears = Slow {
    open: Arc::new(Semaphore::new(0)),
    asked: Arc::default(),
  };
  let stand = stand_hearing(&scratch, stub(0.95, true), Arc::new(ears.clone())).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");

  for _ in 0..6 {
    sound(&mut socket, 200, NOBODY).await;
  }

  // Answered only once everything sent before it was taken in.
  socket.send(Message::Ping(Default::default())).await.expect("it goes");

  let pong = async { while !matches!(socket.next().await, Some(Ok(Message::Pong(_)))) {} };

  tokio::time::timeout(Duration::from_secs(20), pong)
    .await
    .expect("the sound is taken in");
  ears.open.add_permits(1);
  until("the waiting sound is heard", async || ears.asked.lock().unwrap().len() == 2).await;

  // The second hearing is the first's 200 ms again with two steps of what waited.
  assert_eq!(*ears.asked.lock().unwrap(), [20, 60]);
}

// A part of the first voice, its pause judged not ended and then run out.
async fn left_unfinished(socket: &mut Socket, judge: &Stub) -> Value {
  sound(socket, 400, FIRST).await;
  sound(socket, 400, NOBODY).await;
  until("the pause is judged", async || *judge.asked.lock().unwrap() >= 1).await;
  sound(socket, 1_000, NOBODY).await;

  let part = next(socket, "part").await;

  assert_eq!((&part["more"], &part["speaksOn"]), (&json!(true), &json!(false)), "{part}");
  part
}

/// Every event up to the next that tells the sound quiet.
async fn until_quiet(socket: &mut Socket) -> Vec<Value> {
  let mut events = Vec::new();

  while events.last().is_none_or(|event: &Value| event["type"] != "quiet") {
    events.push(event(socket).await);
  }

  events
}

#[tokio::test]
async fn an_unfinished_part_nobody_speaks_after_is_told_rested_once() {
  let scratch = Scratch::new().await;
  let judge = stub(0.1, true);
  let stand = stand(&scratch, judge.clone()).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
  let part = left_unfinished(&mut socket, &judge).await;
  let (began, quiet) = (part["beganMs"].as_u64().unwrap(), part["quietMs"].as_u64().unwrap());

  assert!(quiet >= 1_400 && began >= quiet + 400, "{part}");

  // Two seconds from where the voice stopped, and then long past them.
  sound(&mut socket, 600, NOBODY).await;
  assert_eq!(next(&mut socket, "rested").await["part"], part["id"]);
  sound(&mut socket, 8_000, NOBODY).await;

  let events = until_quiet(&mut socket).await;

  assert!(of(&events, "rested").is_empty(), "{events:?}");
}

#[tokio::test]
async fn an_unfinished_part_another_voice_follows_is_not_told_rested() {
  let scratch = Scratch::new().await;
  let judge = stub(0.1, true);
  let stand = stand(&scratch, judge.clone()).await;
  let mut socket = open(stand.engine, STREAM, TOKEN, None).await.expect("the socket opens");
  let first = left_unfinished(&mut socket, &judge).await;
  let judged = *judge.asked.lock().unwrap();

  sound(&mut socket, 400, SECOND).await;
  sound(&mut socket, 400, NOBODY).await;
  until("the second pause is judged", async || *judge.asked.lock().unwrap() > judged).await;
  sound(&mut socket, 1_000, NOBODY).await;

  let second = next(&mut socket, "part").await;

  sound(&mut socket, 8_000, NOBODY).await;

  let events = until_quiet(&mut socket).await;
  let rested: Vec<&Value> = of(&events, "rested").into_iter().map(|event| &event["part"]).collect();

  assert_ne!(first["id"], second["id"]);
  assert_eq!(rested, [&second["id"]], "{events:?}");
}
