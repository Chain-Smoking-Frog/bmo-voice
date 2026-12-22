//! `GET /hearing-streams`, the socket a live talk is heard over (`docs/boundary-api.md`, 「Spoken talk」): sound comes
//! in as it is made, the words so far go out while it is said, and each part the speaker finishes goes out once it is
//! settled, in the order said.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use futures_util::stream::{FuturesOrdered, FuturesUnordered, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};

use super::live_speech::{MOST_TALK, language_code, put_right, speaker_of};
use super::speech_api::{self, Granted};
use super::speech_services::{self, Reached};
use super::{Refused, Served, query_of};
use crate::callers;
use crate::policy::{POLICY, TalkPolicy};
use crate::speech::api;
use crate::speech::parts::{Cut, Parts};
use crate::speech::turn;
use crate::wire::{HearingControl, HearingEvent, Speaker, SpeechKind};

/// The longest silence a talk may wait out before a part ends.
const MOST_PATIENCE_MS: u64 = 60_000;
/// The most one message of the socket holds.
const MOST_MESSAGE: usize = 1024 * 1024;
const PER_MS: u64 = turn::SAMPLE_RATE as u64 / 1_000;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StreamQuery {
  language: String,
  talk: String,
  silence_ms: u64,
  patience_ms: u64,
  service: Option<i64>,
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

  let upgrade = upgrade.map_err(|why| Refused::bad_request(why.body_text()))?;

  Ok(
    upgrade
      .max_message_size(MOST_MESSAGE)
      .on_upgrade(move |socket| async move { talk(socket, served, person, asked).await }),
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

// A hearing answered: where its sound began and ended, and what was heard.
type Heard<'a> = BoxFuture<'a, (u64, u64, Result<Words, Unheard>)>;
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
  speaker: (Result<Option<Speaker>, String>, u64),
  /// When its speech began and ended.
  began: Instant,
  ended: Instant,
  cut_at: Instant,
  /// How often speech had begun again when it was cut.
  resumes: u64,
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
}

struct Talk<'a> {
  served: &'a Served,
  ear: Ear<'a>,
  asked: &'a StreamQuery,
  policy: TalkPolicy,
  parts: Parts,
  said: Said<'a>,
  card: Option<Card<'a>>,
  began: Option<Instant>,
  /// When the pause standing was told.
  paused: Option<Instant>,
  resumes: u64,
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

    self.said.started += 1;
    self.said.running += 1;
    self.said.heard_to = to;
    self.hearings.push(async move { (from, to, answered.await) }.boxed());

    hearing
  }

  // The words of a WAV as the talk's ear hears them.
  fn hearing(&mut self, wav: Vec<u8>, prefix: Option<String>) -> Hearing<'a> {
    let card = self.card();
    let (served, asked) = (self.served, self.asked);
    match &self.ear {
      Ear::Node(address) => {
        let address = *address;

        async move {
          let waited = Instant::now();
          let granted = match card {
            Some(card) => card.await?,
            None => return Err(Unheard::from(Refused::failed("no card was asked"))),
          };
          let card_wait_ms = waited.elapsed().as_millis() as u64;
          let called = Instant::now();
          let heard = api::hear(
            &served.context.clocks,
            address,
            &granted.shell,
            wav,
            Some(&asked.language),
            prefix.as_deref(),
          )
          .await
          .map_err(|why| Unheard::from(speech_api::refused(&granted.node, why)))?;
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

  fn pause(&mut self) {
    if !self.parts.paused() {
      return;
    }

    self.paused = Some(Instant::now());

    let prefix = self.prefix();

    self.said.last = Some(self.listen(prefix));

    match self.parts.outlasted() {
      Some(cut) => self.settle(cut),
      None => self.judge(),
    }
  }

  fn hear(&mut self, samples: Vec<i16>) {
    self.began.get_or_insert_with(Instant::now);
    // A card refused is asked again by the next hearing, not by the next sound.
    if self.card.is_none() {
      self.card();
    }

    match self.parts.hear(samples) {
      Some(cut) => self.settle(cut),
      None => {
        self.judge();
        self.listen_on();
      }
    }
  }

  // A part cut off is heard to its end and judged for its speaker, and goes out after the parts before it.
  fn settle(&mut self, cut: Cut) {
    // A part cut at its length stands in no pause, so no hearing of its end is out yet.
    let hearing = match self.said.last.take() {
      Some(hearing) => hearing,
      None => self.hearing(turn::wav(&cut.samples), self.prefix()),
    };
    let cut_at = Instant::now();
    let silence = Duration::from_millis(self.asked.silence_ms);
    let began = self.began.take().unwrap_or(cut_at);
    // A part cut at its length stands in no pause: it was being said as it was cut.
    let ended = self.paused.take().and_then(|told| told.checked_sub(silence)).unwrap_or(cut_at);
    let context = &self.served.context;
    let talk = self.asked.talk.clone();
    let resumes = self.resumes;
    let Cut {
      from,
      to,
      samples,
      unfinished,
    } = cut;

    self.said = Said::default();
    self.settling.push_back(
      async move {
        let wav = turn::wav(&samples);
        let (words, speaker) = tokio::join!(hearing, speaker_of(context, &talk, &wav));

        Settled {
          from,
          to,
          unfinished,
          words,
          speaker,
          began,
          ended,
          cut_at,
          resumes,
        }
      }
      .boxed(),
    );
  }
}

// The talk held over `socket` until it closes.
async fn talk(mut socket: WebSocket, served: Served, person: Option<i64>, asked: StreamQuery) {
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
    policy,
    parts: Parts::new(policy, asked.silence_ms, asked.patience_ms),
    said: Said::default(),
    card: None,
    began: None,
    paused: None,
    resumes: 0,
    hearings: FuturesUnordered::new(),
    judgings: FuturesUnordered::new(),
    cards: FuturesUnordered::new(),
    settling: FuturesOrdered::new(),
  };
  let held = Duration::from_secs(policy.card_hold_seconds);
  let mut last_sound = tokio::time::Instant::now();
  let mut numbered = 0_i64;
  let mut sent_ended: Option<Instant> = None;
  let mut unjudged = false;
  // The first byte of a sample whose second is still to come.
  let mut half: Option<u8> = None;

  loop {
    let event = tokio::select! {
      message = socket.recv() => {
        match message {
          Some(Ok(Message::Binary(bytes))) => {
            last_sound = tokio::time::Instant::now();

            let mut sound = half.take().into_iter().collect::<Vec<u8>>();

            sound.extend_from_slice(&bytes);

            let (samples, rest) = sound.as_chunks::<2>();

            half = rest.first().copied();
            talk.hear(samples.iter().map(|&sample| i16::from_le_bytes(sample)).collect());
          }
          Some(Ok(Message::Text(said))) => match serde_json::from_str(&said) {
            Ok(HearingControl::Pause) => talk.pause(),
            Ok(HearingControl::Resume) => {
              talk.said.last = None;
              talk.paused = None;

              if talk.parts.resumed() {
                talk.began = Some(Instant::now());
                talk.resumes += 1;
              }
            }
            Err(why) => {
              eprintln!("voice: a hearing stream was told something it does not know: {why}");

              break;
            }
          },
          Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
          Some(Ok(Message::Close(_)) | Err(_)) | None => break,
        }

        None
      }
      Some((from, to, heard)) = talk.hearings.next() => {
        if from != talk.parts.from() {
          None
        } else {
          talk.said.running = talk.said.running.saturating_sub(1);

          let event = match heard {
            Ok(words) if to >= talk.said.heard_to => {
              talk.said.text = words.text.clone();
              (!words.text.is_empty()
                && !matches!(&talk.ear, Ear::Service(_, reached) if !reached.provider.hears_partials()))
              .then_some(HearingEvent::Partial { text: words.text })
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
            match talk.parts.judged(number, to, probability) {
              Some(cut) => talk.settle(cut),
              None => talk.judge(),
            }
            None
          }
          // Unjudged, a part ends at the patience; said once.
          Err(why) => {
            eprintln!("voice: a talk's pause was not judged: {why}");

            (!std::mem::replace(&mut unjudged, true)).then(|| HearingEvent::failed("turn-unjudged", why))
          }
        }
      }
      Some(_) = talk.cards.next() => None,
      Some(settled) = talk.settling.next() => {
        match settled.words {
          Err(why) => Some(HearingEvent::failed(why.code, why.reason)),
          Ok(mut words) => match put_right(&served.context, &words.text).await {
            Err(why) => Some(HearingEvent::failed(why.code, why.error)),
            Ok(text) if text.trim().is_empty() => None,
            Ok(text) => {
              let (spoke, ms) = settled.speaker;

              if let Value::Object(timings) = &mut words.timings {
                match &spoke {
                  Ok(_) => timings.insert("speakerMs".to_owned(), json!(ms)),
                  Err(why) => timings.insert("speakerFailed".to_owned(), json!(why)),
                };
                timings.insert("settledMs".to_owned(), json!(settled.cut_at.elapsed().as_millis() as u64));
              }

              let speaker = spoke.ok().flatten();

              let after_ms = sent_ended
                .replace(settled.ended)
                .map(|ended| settled.began.saturating_duration_since(ended).as_millis() as u64);

              numbered = crate::now_ms().max(numbered + 1);

              Some(HearingEvent::Part {
                id: numbered,
                text,
                from: settled.from,
                to: settled.to,
                more: settled.unfinished || talk.resumes > settled.resumes,
                after_ms,
                timings: words.timings,
                speaker,
              })
            }
          },
        }
      }
      () = tokio::time::sleep_until(last_sound + held), if talk.card.is_some() => {
        // A hearing still out keeps its own hold to its end.
        talk.card = None;

        None
      }
    };

    if let Some(event) = event
      && tell(&mut socket, &event).await.is_err()
    {
      break;
    }
  }
}

async fn tell(socket: &mut WebSocket, event: &HearingEvent) -> Result<(), axum::Error> {
  let said = serde_json::to_string(event).map_err(axum::Error::new)?;

  socket.send(Message::Text(said.into())).await
}
