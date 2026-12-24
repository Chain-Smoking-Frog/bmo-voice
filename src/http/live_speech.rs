//! The two routes of whole lines a spoken talk stands on (`docs/boundary-api.md`, 「Spoken talk」): an utterance heard
//! by the speech server on the voice node of a card the arbiter's master grants,
//! and a line said in a voice by name, its written words made spoken words first, as bare samples from its first sound
//! on. A hearing or a line that names a registered speech service is asked of that service, with no card.

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use super::speech_api::{self, TIMING};
use super::speech_services::{self, Reached};
use super::syntheses::{line_language, served_voice, unspeakable, within_bounds, within_passage};
use super::voiceprints::seal_of;
use super::{Refused, Served, body_of, query_of};
use crate::callers;
use crate::context::{Clocks, Context};
use crate::policy::POLICY;
use crate::script::reading::Language;
use crate::script::spoken;
use crate::speech::api::{self, SoundFormat};
use crate::speech::correction;
use crate::speech::speaker::{Enrolled, Rules, Who, long_enough};
use crate::speech::turn::{self, SAMPLE_RATE};
use crate::store::{hearing_corrections, voices};
use crate::wire::{Hearing, NewSpeechStream, Speaker, SpeechKind};

/// The most characters a talk's name may run to.
pub(super) const MOST_TALK: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HearingQuery {
  language: Option<String>,
  talk: Option<String>,
  service: Option<i64>,
}

/// Refuses a language that is not written as its two or three letter code.
pub(super) fn language_code(language: &str) -> Result<(), Refused> {
  if (2..=3).contains(&language.len()) && language.bytes().all(|byte| byte.is_ascii_lowercase()) {
    return Ok(());
  }

  Err(Refused::bad_request("a language is its two or three letter code"))
}

/// How long a WAV runs, in seconds.
pub(super) fn wav_seconds(sound: &[u8]) -> Result<f64, Refused> {
  let reader = hound::WavReader::new(std::io::Cursor::new(sound))
    .map_err(|why| Refused::bad_request(format!("the sound is not a WAV: {why}")))?;

  Ok(f64::from(reader.duration()) / f64::from(reader.spec().sample_rate))
}

// Who a hearing is asked of.
enum Ear<'a> {
  /// The speech server at this address, on the node of a card.
  Node(&'a str),
  /// A registered service, and how long the sound runs.
  Service {
    id: i64,
    reached: Box<Reached<'a>>,
    seconds: f64,
  },
}

/// `POST /hearings`: what the speech server, or the service named, hears in a WAV, put right by the hearing
/// corrections, and, where a talk is named, who spoke it. The server's refusal of the sound or its language keeps its
/// status.
pub(super) async fn hearings(
  State(served): State<Served>,
  headers: HeaderMap,
  query: Result<Query<HearingQuery>, QueryRejection>,
  sound: Result<Bytes, BytesRejection>,
) -> Result<Json<Hearing>, Refused> {
  let HearingQuery {
    language,
    talk,
    service,
  } = query_of(query)?;
  let sound = sound.map_err(|why| Refused::bad_request(format!("the sound was not taken: {why}")))?;

  if let Some(language) = &language {
    language_code(language)?;
  }

  if sound.is_empty() {
    return Err(Refused::bad_request("a hearing hears a WAV; this body is empty"));
  }

  if let Some(talk) = &talk
    && !(1..=MOST_TALK).contains(&talk.chars().count())
  {
    return Err(Refused::bad_request(format!("a talk is named by 1 to {MOST_TALK} characters")));
  }

  let context = &served.context;
  // Who hears is settled first, so a refused call counts no voice in the talk.
  let ear = match service {
    Some(id) => {
      let person = callers::owner(&headers)?;
      let reached = speech_services::used(&served, person, id, SpeechKind::Hearing).await?;

      Ear::Service {
        id,
        reached: Box::new(reached),
        seconds: wav_seconds(&sound)?,
      }
    }
    None => {
      let Some(server) = &context.settings.speech_server else {
        return Err(Refused::failed("no speech server is named to hear with"));
      };

      Ear::Node(&server.address)
    }
  };
  let hearing = async {
    match &ear {
      Ear::Node(address) => heard_on_a_node(context, address, &sound, language.as_deref()).await,
      Ear::Service {
        id,
        reached,
        seconds,
      } => {
        let called = std::time::Instant::now();
        let text = reached
          .provider
          .hear(reached.call(), sound.to_vec(), language.as_deref())
          .await
          .map_err(|why| reached.failed(why))?;
        let hear_ms = called.elapsed().as_millis() as u64;

        Ok(Hearing {
          text: text.trim().to_owned(),
          seconds: *seconds,
          timings: json!({ "hearMs": hear_ms, "service": id, "provider": reached.form }),
          speaker: None,
        })
      }
    }
  };
  // The speaker is judged while the node hears, so a talk named costs the hearing no more than the longer of the two.
  let (heard, spoke) = tokio::join!(hearing, async {
    match &talk {
      Some(talk) => Some(speaker_of(context, talk, &sound).await),
      None => None,
    }
  });
  let mut heard = heard?;

  heard.text = put_right(context, &heard.text).await?;

  if let Some((spoke, ms)) = spoke {
    if let Value::Object(timings) = &mut heard.timings {
      match &spoke {
        Ok(_) => timings.insert("speakerMs".to_owned(), json!(ms)),
        Err(why) => timings.insert("speakerFailed".to_owned(), json!(why)),
      };
    }

    heard.speaker = spoke.ok().flatten();
  }

  Ok(Json(heard))
}

// What the speech server on the node of a card the master grants hears.
async fn heard_on_a_node(
  context: &std::sync::Arc<Context>,
  address: &str,
  sound: &[u8],
  language: Option<&str>,
) -> Result<Hearing, Refused> {
  let granted = speech_api::granted(context, "voice hearing".to_owned()).await?;
  let called = std::time::Instant::now();
  let heard = api::hear(&context.clocks, address, &granted.shell, sound.to_vec(), language, None, &[])
    .await
    .map_err(|refused| speech_api::refused(&granted.node, refused))?;
  let mut heard: Hearing = serde_json::from_slice(&heard).map_err(|why| {
    Refused::failed(format!("on {}: the speech server answered no hearing: {why}", granted.node))
  })?;

  if let Value::Object(timings) = &mut heard.timings {
    timings.insert("cardWaitMs".to_owned(), json!(granted.card_wait_ms));
    timings.insert("nodeMs".to_owned(), json!(called.elapsed().as_millis() as u64));
    timings.insert("node".to_owned(), json!(granted.node));
  }

  Ok(heard)
}

// The heard text put right by the table as it stands now, each row that changed it counted once.
pub(super) async fn put_right(context: &Context, text: &str) -> Result<String, Refused> {
  let rows = hearing_corrections::corrections(&context.db).await?;
  let (written, hit) = correction::corrected(text, &rows)
    .map_err(|why| Refused::failed(format!("the hearing corrections were not applied: {why}")))?;

  for heard in hit {
    hearing_corrections::count_hit(&context.db, heard, crate::now_ms()).await?;
  }

  Ok(written)
}

// Who spoke `sound` in `talk`, and what judging took in milliseconds. A sound that is not a 16 kHz mono 16-bit WAV, or
// is shorter than the policy's `min_seconds`, is not judged: it answers nobody and counts for no voice. Where the
// speaker cannot be told apart at all, the sentence says why and the hearing goes without one.
pub(super) async fn speaker_of(
  context: &Context,
  talk: &str,
  sound: &[u8],
) -> (Result<Option<Speaker>, String>, u64) {
  let called = std::time::Instant::now();
  let judged = async {
    let speakers = &POLICY.speakers;
    let seal = seal_of(context)?;
    let Ok(samples) = turn::samples(sound) else {
      return Ok(not_judged(context, talk));
    };

    if !long_enough(samples.len(), speakers.min_seconds) {
      return Ok(not_judged(context, talk));
    }

    let enrolled = context.speakers.enrolled(&context.db, &seal, &speakers.model).await?;
    let seconds = samples.len() as f64 / f64::from(SAMPLE_RATE);
    let embedding = context.speakers.embed(context.settings.speaker_model_file(), samples).await?;
    let now = std::time::Instant::now();
    let judged = context.speakers.judge(talk, &enrolled, &embedding, seconds, Rules::policy(), now);
    let (key, unknown) = match judged.who {
      Who::Known(key) => (Some(key), None),
      Who::Unknown(number) => (None, Some(number)),
    };

    Ok(Some(Speaker {
      key,
      unknown,
      score: judged.score,
      voices: judged.voices as u32,
      utterance: Some(judged.utterance),
      number: None,
      settled: true,
      sure: judged.sure,
    }))
  };

  (judged.await, called.elapsed().as_millis() as u64)
}

fn not_judged(context: &Context, talk: &str) -> Option<Speaker> {
  Some(Speaker {
    key: None,
    unknown: None,
    score: None,
    voices: context.speakers.voices(talk) as u32,
    utterance: None,
    number: None,
    settled: true,
    sure: false,
  })
}

// The registered people a talk's voices are named against.
pub(super) async fn enrolled_people(context: &Context) -> Result<Vec<Enrolled>, String> {
  let seal = seal_of(context)?;

  context.speakers.enrolled(&context.db, &seal, &POLICY.speakers.model).await
}

// The embedding of what a voice itself said in a part, none where that is too short to judge.
pub(super) async fn print_of(context: &Context, spoken: &[i16]) -> Result<Option<Vec<f32>>, String> {
  if !long_enough(spoken.len(), POLICY.speakers.part_min_seconds) {
    return Ok(None);
  }

  let samples = spoken.iter().map(|&sample| f32::from(sample) / 32_768.0).collect();

  context.speakers.embed(context.settings.speaker_model_file(), samples).await.map(Some)
}

/// `POST /speech-streams`: a written line said as 24 kHz mono 16-bit samples by a voice's speech API, or by the
/// registered service named, answered from its first sound on. A caller that goes away lets the answer go.
pub(super) async fn speech_streams(
  State(served): State<Served>,
  headers: HeaderMap,
  read: Result<Json<NewSpeechStream>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  within_bounds(&asked.text, None)?;
  within_passage(asked.passage.as_deref())?;

  let (answering, clocks) = match asked.service {
    Some(id) => said_by_a_service(&served, callers::owner(&headers)?, id, &asked).await?,
    None => (said_by_a_voice(&served.context, &asked).await?, served.context.clocks.clone()),
  };
  let timing = answering.timing.as_deref().and_then(|said| HeaderValue::from_str(said).ok());
  let mut answer = Response::new(Body::from_stream(handed_on(clocks, answering)));

  answer.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/pcm"));

  if let Some(timing) = timing {
    answer.headers_mut().insert(TIMING, timing);
  }

  Ok(answer)
}

async fn named_voice(context: &Context, name: &str) -> Result<voices::VoiceRow, Refused> {
  voices::voice(&context.db, name)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no voice {name}")))
}

// The line as the speech API of the voice named says it.
async fn said_by_a_voice(context: &Context, asked: &NewSpeechStream) -> Result<api::Answering, Refused> {
  let Some(name) = &asked.voice_name else {
    return Err(Refused::bad_request("a speech stream names its voice or a service"));
  };
  let row = named_voice(context, name).await?;

  served_voice(&row)?;

  let script = script(&asked.text)?;
  let language = line_language(asked.language.as_deref(), &script, &row)?;
  let words = converted(context, language, &script).await?;
  let speech = api::of(&row).map_err(Refused::failed)?;
  let key = speech.key(&context.settings).map_err(|why| Refused::failed(why.to_string()))?;

  api::speak(
    &context.clocks,
    &speech.address,
    key.as_deref(),
    &api::Line {
      model: &speech.model,
      voice: &speech.voice,
      input: &words,
      passage: asked.passage.as_deref(),
    },
    SoundFormat::Pcm,
  )
  .await
  .map_err(|why| speech_api::refused_by(why.status, why.why))
}

// The line as the registered service says it, and the clocks its sound goes on by. A voice named beside it only says
// what language a line that shows none is in; a line whose language nothing says is handed on unconverted.
async fn said_by_a_service(
  served: &Served,
  person: Option<i64>,
  id: i64,
  asked: &NewSpeechStream,
) -> Result<(api::Answering, Clocks), Refused> {
  let context = &served.context;
  let reached = speech_services::used(served, person, id, SpeechKind::Speech).await?;
  let row = match &asked.voice_name {
    Some(name) => Some(named_voice(context, name).await?),
    None => None,
  };
  let script = script(&asked.text)?;
  let language = match &asked.language {
    Some(named) => Some(
      Language::parse(named)
        .ok_or_else(|| Refused::bad_request(format!("there is no language {named}")))?,
    ),
    None => Language::of_line(&script).or_else(|| row.and_then(|row| Language::parse(&row.language))),
  };
  let words = match language {
    Some(language) => converted(context, language, &script).await?,
    None => script,
  };
  let answering = reached
    .provider
    .speak(reached.call(), &reached.voice, &words, language.map(Language::code))
    .await
    .map_err(|why| reached.failed(why))?;

  Ok((answering, reached.clocks))
}

// The written line as a script for the ear.
fn script(text: &str) -> Result<String, Refused> {
  let script = spoken::finished_script(&spoken::spoken_script(text));

  if script.trim().is_empty() {
    return Err(Refused::bad_request("a speech stream says a text; this one has nothing to say"));
  }

  Ok(script)
}

// A script converted as a synthesis's words are.
async fn converted(context: &Context, language: Language, script: &str) -> Result<String, Refused> {
  let conversion = crate::speech::spoken::converted(context, language, script).await?;

  Ok(crate::speech::spoken::mechanical(&conversion, language).map_err(unspeakable)?.words)
}

// The samples handed on as they come; a sound that breaks off or stands still fails the stream, so no part of a line
// reads as a whole one.
fn handed_on(
  clocks: Clocks,
  mut answering: api::Answering,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
  let first = Bytes::from(std::mem::take(&mut answering.first));

  futures_util::stream::unfold(Some((Some(first), answering, clocks)), |state| async move {
    let (first, mut answering, clocks) = state?;

    if let Some(first) = first {
      return Some((Ok(first), Some((None, answering, clocks))));
    }

    match answering.next(&clocks).await {
      Ok(Some(bytes)) => Some((Ok(bytes), Some((None, answering, clocks)))),
      Ok(None) => None,
      Err(why) => {
        eprintln!("voice: a speech stream was cut after its first sound: {why}");

        Some((Err(std::io::Error::other(why.why)), None))
      }
    }
  })
}
