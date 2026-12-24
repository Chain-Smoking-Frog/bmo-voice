//! `GET /hearing-streams`, the socket a live talk is heard over (`docs/boundary-api.md`, 「Spoken talk」): sound comes
//! in as it is made, the words so far go out while it is said, and each part the speaker finishes goes out once it is
//! settled, in the order said.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use futures_util::stream::{FuturesOrdered, FuturesUnordered, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};

use super::live_speech::{MOST_TALK, enrolled_people, language_code, print_of, put_right};
use super::speech_api::{self, Granted};
use super::speech_services::{self, Reached};
use super::{Refused, Served, query_of};
use crate::callers;
use crate::context::Context;
use crate::policy::{POLICY, TalkPolicy};
use crate::script::convert;
use crate::script::reading::Language;
use crate::speech::api;
use crate::speech::parts::{Cut, Parts};
use crate::speech::sounds::Sounds;
use crate::speech::speaker::{Named, Rules as Naming, Said as Spoken, Tracked};
use crate::speech::tracker::{Heard as Voices, Rules};
use crate::speech::turn;
use crate::store::voices;
use crate::wire::{HearingEvent, Speaker, SpeechKind};

/// The longest silence a talk may wait out before a part ends.
const MOST_PATIENCE_MS: u64 = 60_000;
/// The most one message of the socket holds.
const MOST_MESSAGE: usize = 1024 * 1024;
const PER_MS: u64 = turn::SAMPLE_RATE as u64 / 1_000;
/// The sound between two tellings that no part holds any before it, while nobody speaks.
const QUIET_EVERY: u64 = 5_000 * PER_MS;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StreamQuery {
  language: String,
  talk: String,
  silence_ms: u64,
  patience_ms: u64,
  service: Option<i64>,
  /// The keys of the voices the caller expects to hear, separated by commas.
  #[serde(default)]
  expected: String,
  /// The names the caller would have heard rightly, the most wanted first, separated by commas.
  #[serde(default)]
  names: String,
}

/// The most names one hearing listens for; a longer list is apt to be read back from a short sound.
const MOST_NAMES: usize = 4;

// The names a talk listens for, as its language says them.
async fn listened_for(context: &Context, asked: &StreamQuery) -> Result<Vec<String>, Refused> {
  let given: Vec<&str> = asked.names.split(',').map(str::trim).filter(|name| !name.is_empty()).collect();

  if given.is_empty() {
    return Ok(Vec::new());
  }

  let table = match Language::parse(&asked.language) {
    Some(language) => Some((language, voices::said_names(&context.db).await?)),
    None => None,
  };
  let mut names: Vec<String> = Vec::new();

  for name in given {
    let said = match &table {
      Some((language, rows)) => {
        convert::convert(name, *language, rows)
          .map_err(|why| Refused::failed(format!("a name was not said: {why}")))?
          .line
      }
      None => name.to_owned(),
    };

    if names.len() < MOST_NAMES && !names.contains(&said) {
      names.push(said);
    }
  }

  Ok(names)
}

/// `GET /hearing-streams`: refused before the upgrade where the talk could not be heard.
pub(super) async fn hearing_streams(
  State(served): State<Served>,
  headers: HeaderMap,
  query: Result<Query<StreamQuery>, QueryRejection>,
  upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, Refused> {
  let asked = query_of(query)?;

  language_code(&asked.language)?;

  if !(1..=MOST_TALK).contains(&asked.talk.chars().count()) {
    return Err(Refused::bad_request(format!("a talk is named by 1 to {MOST_TALK} characters")));
  }

  if !(asked.silence_ms..=MOST_PATIENCE_MS).contains(&asked.patience_ms) {
    return Err(Refused::bad_request(format!(
      "patienceMs is at least silenceMs and at most {MOST_PATIENCE_MS}"
    )));
  }

  let person = callers::owner(&headers)?;

  match asked.service {
    Some(id) => drop(speech_services::used(&served, person, id, SpeechKind::Hearing).await?),
    None if served.context.settings.speech_server.is_none() => {
      return Err(Refused::failed("no speech server is named to hear with"));
    }
    None => {}
  }

  // A talk's parts are cut by who speaks and its other sounds named, which takes all three models.
  let settings = &served.context.settings;

  for (model, file) in [
    ("diarizer", settings.diarizer_file()),
    ("speaker", settings.speaker_model_file()),
    ("sound", settings.sounds_file()),
  ] {
    if !file.is_file() {
      return Err(Refused::failed(format!(
        "the {model} model is not installed: there is no {}",
        file.display()
      )));
    }
  }

  let upgrade = upgrade.map_err(|why| Refused::bad_request(why.body_text()))?;
  let names = listened_for(&served.context, &asked).await?;

  Ok(
    upgrade
      .max_message_size(MOST_MESSAGE)
      .on_upgrade(move |socket| async move { talk(socket, served, person, asked, names).await }),
  )
}

// Why a hearing gave nothing, kept so every waiter on it is told.
#[derive(Clone, Debug)]
struct Unheard {
  code: &'static str,
  reason: String,
}

impl From<Refused> for Unheard {
  fn from(why: Refused) -> Self {
    Self {
      code: why.code,
      reason: why.error,
    }
  }
}

#[derive(Clone, Debug)]
struct Words {
  text: String,
  timings: Value,
}

type Hearing<'a> = Shared<BoxFuture<'a, Result<Words, Unheard>>>;
type Card<'a> = Shared<BoxFuture<'a, Result<Arc<Granted>, Unheard>>>;

// A hearing answered: where its sound began and ended, what was heard, and who was then judged to say it.
type Heard<'a> = BoxFuture<'a, (u64, u64, Result<Words, Unheard>, Option<Speaker>)>;
// A step of the talk answered: its sound, and who spoke in it.
type Diarized<'a> = BoxFuture<'a, (Vec<i16>, Result<Voices, String>)>;
// A judging answered: its pause, where its sound ended, and the probability.
type Judging<'a> = BoxFuture<'a, (u64, u64, Result<f32, String>)>;

// Who hears the talk.
enum Ear<'a> {
  Node(&'a str),
  Service(i64, Arc<Reached<'a>>),
}

// What a part that was cut comes to.
struct Settled {
  from: u64,
  to: u64,
  unfinished: bool,
  words: Result<Words, Unheard>,
  /// The embedding of what its voice said, how long that ran, and how long embedding it took in milliseconds.
  print: Result<Option<Vec<f32>>, String>,
  seconds: f64,
  print_ms: u64,
  voice: Tracked,
  /// Where its voice began and ended speaking.
  began: u64,
  ended: u64,
  cut_at: Instant,
  owner: u32,
  /// How many parts its voice had opened when it was cut.
  opening: u64,
}

// What the part being said has had heard of it.
#[derive(Default)]
struct Said<'a> {
  /// The words last heard, and where the sound they were heard in ended.
  text: String,
  heard_to: u64,
  /// The hearings started, and those not yet answered.
  started: u32,
  running: u32,
  /// The hearing of the pause standing.
  last: Option<Hearing<'a>>,
  /// Who the part's voice was last judged to be.
  speaker: Option<Speaker>,
}

struct Talk<'a> {
  served: &'a Served,
  ear: Ear<'a>,
  asked: &'a StreamQuery,
  expected: Arc<Vec<String>>,
  /// The names listened for.
  names: Arc<Vec<String>>,
  /// The tracker that numbers the voices heard.
  tracker: u64,
  policy: TalkPolicy,
  parts: Parts,
  sounds: Sounds,
  said: Said<'a>,
  card: Option<Card<'a>>,
  /// Whether a card was asked at the talk's first sound.
  warmed: bool,
  /// When a voice was last heard.
  voiced: tokio::time::Instant,
  /// The sound still to be a step, and how much sound has come, and when the latest of it did.
  pending: Vec<i16>,
  received: u64,
  arrived: Instant,
  /// The pause the part's words were last heard at.
  heard_pause: Option<u64>,
  /// Whether `speaking` was last told on, and the sound up to which no part holds any was last told.
  told_speaking: bool,
  told_quiet: u64,
  /// The part last told with more to come, by its number and where its voice stopped, until it is told rested.
  resting: Option<(i64, u64)>,
  /// The latest number given a part or a sound.
  numbered: i64,
  /// Whether a sound was not named, which is logged once.
  untagged: bool,
  tagging: FuturesUnordered<BoxFuture<'a, Result<Vec<f32>, String>>>,
  diarizing: FuturesUnordered<Diarized<'a>>,
  hearings: FuturesUnordered<Heard<'a>>,
  judgings: FuturesUnordered<Judging<'a>>,
  cards: FuturesUnordered<Card<'a>>,
  settling: FuturesOrdered<BoxFuture<'a, Settled>>,
}

impl<'a> Talk<'a> {
  // The card the talk holds, asked where it holds none.
  fn card(&mut self) -> Option<Card<'a>> {
    if !matches!(self.ear, Ear::Node(_)) {
      return None;
    }

    if let Some(card) = &self.card
      && !matches!(card.peek(), Some(Err(_)))
    {
      return Some(card.clone());
    }

    let context = &self.served.context;
    let card = async move {
      speech_api::granted(context, "voice hearing".to_owned())
        .await
        .map(Arc::new)
        .map_err(Unheard::from)
    }
    .boxed()
    .shared();

    self.cards.push(card.clone());
    self.card = Some(card.clone());

    Some(card)
  }

  // A hearing of the part from its start to where the sound stands, going on from `prefix`, its answer the part's
  // words so far.
  fn listen(&mut self, prefix: Option<String>) -> Hearing<'a> {
    let hearing = self.hearing(turn::wav(self.parts.samples()), prefix);
    let (from, to) = (self.parts.from(), self.parts.end());
    let answered = hearing.clone();
    let guessing = self.guessing();

    self.said.started += 1;
    self.said.running += 1;
    self.said.heard_to = to;
    self.hearings.push(
      async move {
        let (words, speaker) = tokio::join!(answered, guessing);

        (from, to, words, speaker)
      }
      .boxed(),
    );

    hearing
  }

  // Who the open part's voice seems to be by what it has said so far, asked until no more is to be told of it, and
  // by no one where the ear tells no words before a part ends.
  fn guessing(&self) -> BoxFuture<'a, Option<Speaker>> {
    let owner = self
      .parts
      .owner()
      .filter(|_| !matches!(&self.ear, Ear::Service(_, reached) if !reached.provider.hears_partials()));
    let Some(number) = owner else {
      return std::future::ready(None).boxed();
    };

    if self.said.speaker.as_ref().is_some_and(|speaker| speaker.settled) {
      return std::future::ready(self.said.speaker.clone()).boxed();
    }

    let spoken = self.parts.spoken(number, self.parts.end());
    let voice = Tracked {
      tracker: self.tracker,
      number,
    };
    let context = &self.served.context;
    let talk = self.asked.talk.clone();
    let expected = Arc::clone(&self.expected);

    async move {
      let enrolled = enrolled_people(context).await.ok()?;
      let print = print_of(context, &spoken).await.ok()?;
      let said = Spoken {
        enrolled: &enrolled,
        expected: &expected,
        print: print.as_deref(),
        seconds: seconds_of(&spoken),
      };
      let named = context.speakers.guess(&talk, voice, said, Naming::policy(), Instant::now());

      Some(speaker(named, number, None))
    }
    .boxed()
  }

  // The words of a WAV as the talk's ear hears them.
  fn hearing(&mut self, wav: Vec<u8>, prefix: Option<String>) -> Hearing<'a> {
    let card = self.card();
    let (served, asked) = (self.served, self.asked);
    match &self.ear {
      Ear::Node(address) => {
        let address = *address;
        let names = Arc::clone(&self.names);

        async move {
          let waited = Instant::now();
          let granted = match card {
            Some(card) => card.await?,
            None => return Err(Unheard::from(Refused::failed("no card was asked"))),
          };
          let card_wait_ms = waited.elapsed().as_millis() as u64;
          let called = Instant::now();
          let hear = async |sound, names: &[String]| {
            api::hear(
              &served.context.clocks,
              address,
              &granted.shell,
              sound,
              Some(&asked.language),
              prefix.as_deref(),
              names,
            )
            .await
          };
          let mut heard = hear(wav.clone(), &names).await;

          // A node whose speech server is not up to date refuses `names`, and the part is still to be heard.
          if !names.is_empty() && heard.as_ref().is_err_and(|why| why.status == Some(StatusCode::BAD_REQUEST)) {
            eprintln!("voice: the speech server on {} refused the names, so none are listened for", granted.node);
            heard = hear(wav, &[]).await;
          }

          let heard = heard.map_err(|why| Unheard::from(speech_api::refused(&granted.node, why)))?;
          let mut heard: crate::wire::Hearing = serde_json::from_slice(&heard).map_err(|why| {
            Refused::failed(format!("on {}: the speech server answered no hearing: {why}", granted.node))
          })?;

          if let Value::Object(timings) = &mut heard.timings {
            timings.insert("cardWaitMs".to_owned(), json!(card_wait_ms));
            timings.insert("nodeMs".to_owned(), json!(called.elapsed().as_millis() as u64));
            timings.insert("node".to_owned(), json!(granted.node));
          }

          Ok(Words {
            text: heard.text,
            timings: heard.timings,
          })
        }
        .boxed()
      }
      Ear::Service(id, reached) => {
        let id = *id;
        let provider = reached.provider;
        let reached = Arc::clone(reached);
        let form = reached.form;

        async move {
          let called = Instant::now();
          let text = provider
            .hear(reached.call(), wav, Some(&asked.language))
            .await
            .map_err(|why| Unheard::from(reached.failed(why)))?;

          Ok(Words {
            text: text.trim().to_owned(),
            timings: json!({ "hearMs": called.elapsed().as_millis() as u64, "service": id, "provider": form }),
          })
        }
        .boxed()
      }
    }
    .shared()
  }

  // The words so far, to go on from: the first two hearings of a part hear it afresh.
  fn prefix(&self) -> Option<String> {
    (matches!(self.ear, Ear::Node(_)) && self.said.started >= 2 && !self.said.text.is_empty())
      .then(|| self.said.text.clone())
  }

  // The words are asked again once enough new sound of a part being said is there and no hearing of it is out.
  fn listen_on(&mut self) {
    let goes_on = match &self.ear {
      Ear::Node(_) => true,
      Ear::Service(_, reached) => reached.provider.hears_partials(),
    };
    let new = self.parts.end().saturating_sub(self.said.heard_to.max(self.parts.from()));

    if goes_on
      && self.parts.speaking()
      && self.said.running == 0
      && new >= self.policy.partial_new_ms * PER_MS
    {
      let prefix = self.prefix();

      drop(self.listen(prefix));
    }
  }

  fn judge(&mut self) {
    let Some((number, to)) = self.parts.due() else {
      return;
    };
    let samples = self.parts.samples().iter().map(|&sample| f32::from(sample) / 32_768.0).collect();
    let context = &self.served.context;

    self.judgings.push(
      async move {
        let file = context.settings.turn_model_file();

        (number, to, context.turns.0.judge(file, samples).await)
      }
      .boxed(),
    );
  }

  fn receive(&mut self, samples: Vec<i16>) {
    self.received += samples.len() as u64;
    self.arrived = Instant::now();
    self.pending.extend(samples);

    // The card is asked at the first sound, so that the first part does not wait for it.
    if !std::mem::replace(&mut self.warmed, true) {
      self.voiced = tokio::time::Instant::now();
      self.card();
    }

    self.diarize();
  }

  // Who speaks is asked of the whole steps waiting, one asking at a time, up to a most that keeps pauses seen.
  fn diarize(&mut self) {
    let step = (POLICY.live.step_ms * PER_MS) as usize;

    let most = (POLICY.live.step_most_ms * PER_MS) as usize;
    let whole = self.pending.len().min(most) / step * step;

    if !self.diarizing.is_empty() || whole == 0 {
      return;
    }

    let fresh: Vec<i16> = self.pending.drain(..whole).collect();
    let context = &self.served.context;
    let talk = self.asked.talk.clone();

    self.diarizing.push(
      async move {
        let now = Instant::now();
        let tracker = context.trackers.of(&talk, Rules::policy(), now);
        let diarizer = context.settings.diarizer_file();
        let speaker = context.settings.speaker_model_file();
        let heard = tracker
          .lock()
          .await
          .hear(
            &fresh,
            now,
            |sound| context.ears.0.voices(diarizer, sound),
            |sound| context.speakers.embed(speaker.clone(), sound),
          )
          .await;

        (fresh, heard)
      }
      .boxed(),
    );
  }

  fn hear(&mut self, sound: &[i16], heard: &Voices) {
    self.tracker = heard.tracker;

    if heard.frames.iter().skip(heard.before).any(|voices| !voices.is_empty()) {
      self.voiced = tokio::time::Instant::now();
      // A card let go, or refused, is asked again as a voice is heard.
      self.card();
    }

    self.sounds.hear(sound, heard);
    self.tag();

    let cuts = self.parts.hear(sound, heard);

    self.follow(cuts);
    self.diarize();
  }

  // What sounds where nobody speaks is asked of the tagger, one asking at a time.
  fn tag(&mut self) {
    if let Some(window) = self.sounds.window() {
      let context = &self.served.context;

      self.tagging.push(context.ears.0.sounds(context.settings.sounds_file(), window.samples));
    }
  }

  // A sound the tagger could not name is let go; the talk goes on.
  fn tagged(&mut self, heard: Result<Vec<f32>, String>) {
    match heard {
      Ok(probabilities) => self.sounds.answered(&probabilities),
      Err(why) => {
        self.sounds.unanswered();

        if !std::mem::replace(&mut self.untagged, true) {
          eprintln!("voice: what sounds in a talk was not heard: {why}");
        }
      }
    }
  }

  fn number(&mut self) -> i64 {
    self.numbered = crate::now_ms().max(self.numbered + 1);
    self.numbered
  }

  // Settles the parts cut, and hears and judges what the part now open asks for.
  fn follow(&mut self, cuts: Vec<Cut>) {
    for cut in cuts {
      self.settle(cut);
    }

    let pause = self.parts.pause();

    if pause != self.heard_pause {
      self.heard_pause = pause;
      self.said.last = None;

      if pause.is_some() {
        let prefix = self.prefix();

        self.said.last = Some(self.listen(prefix));
      }
    }

    self.judge();
    self.listen_on();
  }

  // A part cut off is heard to its end and judged for its speaker, and goes out after the parts before it.
  fn settle(&mut self, cut: Cut) {
    // The hearing of its own pause serves, unless another voice's words may be in it.
    let hearing = match self.said.last.take() {
      Some(hearing) if !cut.mixed && cut.pause == self.heard_pause => hearing,
      _ => {
        let prefix = if cut.mixed { None } else { self.prefix() };

        self.hearing(turn::wav(&cut.samples), prefix)
      }
    };
    let cut_at = Instant::now();
    let context = &self.served.context;
    let Cut {
      from,
      to,
      unfinished,
      spoken,
      owner,
      opening,
      began,
      ended,
      ..
    } = cut;
    let voice = Tracked {
      tracker: self.tracker,
      number: owner,
    };

    self.said = Said::default();
    self.heard_pause = None;
    self.told_quiet = to;
    self.settling.push_back(
      async move {
        let printing = async {
          let called = Instant::now();
          let print = print_of(context, &spoken).await;

          (print, called.elapsed().as_millis() as u64)
        };
        let (words, (print, print_ms)) = tokio::join!(hearing, printing);

        Settled {
          from,
          to,
          unfinished,
          words,
          print,
          seconds: seconds_of(&spoken),
          print_ms,
          voice,
          began,
          ended,
          cut_at,
          owner,
          opening,
        }
      }
      .boxed(),
    );
  }

  // How long ago the sample `at` of the sound sent was made, in milliseconds.
  fn ago(&self, at: u64) -> u64 {
    self.received.saturating_sub(at) / PER_MS + self.arrived.elapsed().as_millis() as u64
  }

  // What the talk's state has to tell that it has not: a sound heard, whether a part is being said, and while none is,
  // that an unfinished one was left there, and how far the sound holds no part and no sound still to be told.
  fn news(&mut self) -> Option<HearingEvent> {
    if let Some(told) = self.sounds.told() {
      return Some(HearingEvent::Sound {
        id: self.number(),
        from: told.from,
        to: told.to,
        began_ms: self.ago(told.from),
        quiet_ms: self.ago(told.to),
        sounds: told.sounds,
      });
    }

    let on = self.parts.open() || !self.settling.is_empty() || (self.told_speaking && !self.parts.hushed());

    if on != self.told_speaking {
      self.told_speaking = on;

      return Some(HearingEvent::Speaking { on });
    }

    if !on
      && self.parts.hushed()
      && let Some((part, ended)) = self.resting
      && self.parts.end() >= ended + self.policy.rest_ms * PER_MS
    {
      self.resting = None;

      return Some(HearingEvent::Rested { part });
    }

    let to = self.parts.from().min(self.sounds.needed_from());

    if on || !self.parts.hushed() || to < self.told_quiet + QUIET_EVERY {
      return None;
    }

    self.told_quiet = to;

    Some(HearingEvent::Quiet {
      to: self.told_quiet,
    })
  }
}

fn seconds_of(sound: &[i16]) -> f64 {
  sound.len() as f64 / f64::from(turn::SAMPLE_RATE)
}

// What an event says of the voice `number`.
fn speaker(named: Named, number: u32, utterance: Option<u64>) -> Speaker {
  Speaker {
    key: named.key,
    unknown: named.unknown,
    score: named.score,
    voices: named.voices as u32,
    utterance,
    number: Some(number),
    settled: named.settled,
    sure: named.sure,
  }
}

// Who spoke a part that is kept, written down in the talk.
async fn named(
  served: &Served,
  talk: &str,
  expected: &[String],
  settled: &Settled,
) -> Result<Speaker, String> {
  let context = &served.context;
  let print = settled.print.as_ref().map_err(Clone::clone)?;
  let enrolled = enrolled_people(context).await?;
  let said = Spoken {
    enrolled: &enrolled,
    expected,
    print: print.as_deref(),
    seconds: settled.seconds,
  };
  let named = context.speakers.name(talk, settled.voice, said, Naming::policy(), Instant::now());
  let utterance = named.utterance;

  Ok(speaker(named, settled.voice.number, utterance))
}

// The talk held over `socket` until it closes.
async fn talk(
  mut socket: WebSocket,
  served: Served,
  person: Option<i64>,
  asked: StreamQuery,
  names: Vec<String>,
) {
  let ear = match asked.service {
    Some(id) => match speech_services::used(&served, person, id, SpeechKind::Hearing).await {
      Ok(reached) => Ear::Service(id, Arc::new(reached)),
      Err(why) => {
        let _ = tell(&mut socket, &HearingEvent::failed(why.code, why.error)).await;

        return;
      }
    },
    None => match &served.context.settings.speech_server {
      Some(server) => Ear::Node(&server.address),
      None => return,
    },
  };
  let policy = POLICY.talk;
  let mut talk = Talk {
    served: &served,
    ear,
    asked: &asked,
    names: Arc::new(names),
    expected: Arc::new(
      asked.expected.split(',').filter(|key| !key.is_empty()).map(str::to_owned).collect(),
    ),
    tracker: 0,
    policy,
    parts: Parts::new(policy, asked.silence_ms, asked.patience_ms),
    sounds: Sounds::new(POLICY.live),
    said: Said::default(),
    card: None,
    warmed: false,
    voiced: tokio::time::Instant::now(),
    pending: Vec::new(),
    received: 0,
    arrived: Instant::now(),
    heard_pause: None,
    told_speaking: false,
    told_quiet: 0,
    resting: None,
    numbered: 0,
    untagged: false,
    tagging: FuturesUnordered::new(),
    diarizing: FuturesUnordered::new(),
    hearings: FuturesUnordered::new(),
    judgings: FuturesUnordered::new(),
    cards: FuturesUnordered::new(),
    settling: FuturesOrdered::new(),
  };
  let held = Duration::from_secs(policy.card_hold_seconds);
  let mut sent_ended: Option<u64> = None;
  let mut unjudged = false;
  // The first byte of a sample whose second is still to come.
  let mut half: Option<u8> = None;

  loop {
    let event = tokio::select! {
      message = socket.recv() => {
        match message {
          Some(Ok(Message::Binary(bytes))) => {
            let mut sound = half.take().into_iter().collect::<Vec<u8>>();

            sound.extend_from_slice(&bytes);

            let (samples, rest) = sound.as_chunks::<2>();

            half = rest.first().copied();
            talk.receive(samples.iter().map(|&sample| i16::from_le_bytes(sample)).collect());
          }
          // Text says nothing the sound does not.
          Some(Ok(Message::Text(_) | Message::Ping(_) | Message::Pong(_))) => {}
          Some(Ok(Message::Close(_)) | Err(_)) | None => break,
        }

        None
      }
      Some((sound, heard)) = talk.diarizing.next() => {
        match heard {
          Ok(heard) => {
            talk.hear(&sound, &heard);

            None
          }
          // Without who speaks no part can be told from the next.
          Err(why) => {
            eprintln!("voice: who speaks in a talk was not heard: {why}");
            let _ = tell(&mut socket, &HearingEvent::failed("failed", why)).await;

            break;
          }
        }
      }
      Some((from, to, heard, speaker)) = talk.hearings.next() => {
        if from != talk.parts.from() {
          None
        } else {
          talk.said.running = talk.said.running.saturating_sub(1);
          talk.said.speaker = speaker.or_else(|| talk.said.speaker.take());

          let event = match heard {
            Ok(words) if to >= talk.said.heard_to => {
              talk.said.text = words.text.clone();
              (!words.text.is_empty()
                && !matches!(&talk.ear, Ear::Service(_, reached) if !reached.provider.hears_partials()))
              .then(|| HearingEvent::Partial { text: words.text, speaker: talk.said.speaker.clone() })
            }
            Ok(_) => None,
            Err(why) => {
              eprintln!("voice: the words so far of a talk were not heard: {}", why.reason);
              None
            }
          };

          talk.listen_on();
          event
        }
      }
      Some((number, to, judged)) = talk.judgings.next() => {
        match judged {
          Ok(probability) => {
            let cuts = talk.parts.judged(number, to, probability);

            talk.follow(cuts);
            None
          }
          // Unjudged, a part ends at the patience; said once.
          Err(why) => {
            eprintln!("voice: a talk's pause was not judged: {why}");

            (!std::mem::replace(&mut unjudged, true)).then(|| HearingEvent::failed("turn-unjudged", why))
          }
        }
      }
      Some(heard) = talk.tagging.next() => {
        talk.tagged(heard);
        None
      }
      Some(_) = talk.cards.next() => None,
      Some(settled) = talk.settling.next() => {
        match settled.words.clone() {
          Err(why) => {
            talk.resting = None;
            Some(HearingEvent::failed(why.code, why.reason))
          }
          Ok(mut words) => match put_right(&served.context, &words.text).await {
            Err(why) => {
              talk.resting = None;
              Some(HearingEvent::failed(why.code, why.error))
            }
            Ok(text) if text.trim().is_empty() => None,
            Ok(text) => {
              let spoke = named(&served, &asked.talk, &talk.expected, &settled).await;
              let ms = settled.print_ms;

              if let Value::Object(timings) = &mut words.timings {
                match &spoke {
                  Ok(_) => timings.insert("speakerMs".to_owned(), json!(ms)),
                  Err(why) => timings.insert("speakerFailed".to_owned(), json!(why)),
                };
                timings.insert("settledMs".to_owned(), json!(settled.cut_at.elapsed().as_millis() as u64));
              }

              let speaker = spoke.ok();

              let after_ms = sent_ended
                .replace(settled.ended)
                .map(|ended| settled.began.saturating_sub(ended) / PER_MS);

              let id = talk.number();
              let speaks_on = talk.parts.openings(settled.owner) > settled.opening;
              let more = settled.unfinished || speaks_on;

              talk.resting = more.then_some((id, settled.ended));

              Some(HearingEvent::Part {
                id,
                text,
                from: settled.from,
                to: settled.to,
                more,
                speaks_on,
                after_ms,
                began_ms: talk.ago(settled.began),
                quiet_ms: talk.ago(settled.ended),
                timings: words.timings,
                speaker,
              })
            }
          },
        }
      }
      () = tokio::time::sleep_until(talk.voiced + held), if talk.card.is_some() => {
        // A hearing still out keeps its own hold to its end.
        talk.card = None;

        None
      }
    };

    for event in event.into_iter().chain(std::iter::from_fn(|| talk.news())) {
      if tell(&mut socket, &event).await.is_err() {
        return;
      }
    }
  }
}

async fn tell(socket: &mut WebSocket, event: &HearingEvent) -> Result<(), axum::Error> {
  let said = serde_json::to_string(event).map_err(axum::Error::new)?;

  socket.send(Message::Text(said.into())).await
}
