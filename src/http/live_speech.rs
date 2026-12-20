//! The three routes a spoken talk stands on (`docs/boundary-api.md`, 「Spoken talk」): an utterance heard by the speech
//! server on the voice node of a card the arbiter's master grants, whether a speaker is done judged in this process,
//! and a line said in a voice by name, its written words made spoken words first, as bare samples from its first sound
//! on.

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use super::speech_api::{self, TIMING};
use super::{Refused, Served, body_of, line_language, query_of, served_voice, unspeakable, within_bounds};
use crate::context::Context;
use crate::script::spoken;
use crate::speech::api::{self, SoundFormat};
use crate::speech::spoken::NotConverted;
use crate::speech::turn;
use crate::store::voices;
use crate::wire::{Hearing, NewSpeechStream, TurnEnd};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HearingQuery {
  language: Option<String>,
}

/// `POST /hearings`: what the speech server hears in a WAV. The server's refusal of the sound or its language keeps
/// its status.
pub(super) async fn hearings(
  State(served): State<Served>,
  query: Result<Query<HearingQuery>, QueryRejection>,
  sound: Result<Bytes, BytesRejection>,
) -> Result<Json<Hearing>, Refused> {
  let HearingQuery { language } = query_of(query)?;
  let sound = sound.map_err(|why| Refused::bad_request(format!("the sound was not taken: {why}")))?;

  if let Some(language) = &language
    && !(2..=3).contains(&language.len()) | !language.bytes().all(|byte| byte.is_ascii_lowercase())
  {
    return Err(Refused::bad_request("a language is its two or three letter code"));
  }

  if sound.is_empty() {
    return Err(Refused::bad_request("a hearing hears a WAV; this body is empty"));
  }

  let context = &served.context;
  let Some(server) = &context.settings.speech_server else {
    return Err(Refused::failed("no speech server is named to hear with"));
  };
  let granted = speech_api::granted(context, "voice hearing".to_owned()).await?;
  let called = std::time::Instant::now();
  let heard =
    api::hear(&context.clocks, &server.address, &granted.shell, sound.to_vec(), language.as_deref())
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

  Ok(Json(heard))
}

/// `POST /turn-ends`: whether the speaker of a 16 kHz mono 16-bit WAV is done, asking for no card and no node.
pub(super) async fn turn_ends(
  State(served): State<Served>,
  sound: Result<Bytes, BytesRejection>,
) -> Result<Json<TurnEnd>, Refused> {
  let sound = sound.map_err(|why| Refused::bad_request(format!("the sound was not taken: {why}")))?;
  let called = std::time::Instant::now();
  let samples = turn::samples(&sound).map_err(Refused::bad_request)?;
  let context = &served.context;
  let judged = context
    .turns
    .judge(context.settings.turn_model_file(), samples)
    .await
    .map_err(Refused::failed)?;

  Ok(Json(TurnEnd {
    ended: judged.ended,
    probability: judged.probability,
    ms: called.elapsed().as_millis() as u64,
  }))
}

/// `POST /speech-streams`: a written line said by a voice's speech API as 24 kHz mono 16-bit samples, answered from
/// its first sound on. A caller that goes away lets the API's answer go.
pub(super) async fn speech_streams(
  State(served): State<Served>,
  read: Result<Json<NewSpeechStream>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;
  let context = &served.context;

  within_bounds(&asked.text, None)?;

  let row = voices::voice(&context.db, &asked.voice_name)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no voice {}", asked.voice_name)))?;

  served_voice(&row)?;

  let words = words(context, &asked, &row).await?;
  let speech = api::of(&row).map_err(Refused::failed)?;
  let key = speech.key(&context.settings).map_err(|why| Refused::failed(why.to_string()))?;
  let answering = api::speak(
    &context.clocks,
    &speech.address,
    key.as_deref(),
    &speech.model,
    &speech.voice,
    &words,
    SoundFormat::Pcm,
  )
  .await
  .map_err(|why| speech_api::refused_by(why.status, why.why))?;
  let timing = answering.timing.as_deref().and_then(|said| HeaderValue::from_str(said).ok());
  let mut answer = Response::new(Body::from_stream(handed_on(served.clone(), answering)));

  answer.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/pcm"));

  if let Some(timing) = timing {
    answer.headers_mut().insert(TIMING, timing);
  }

  Ok(answer)
}

// The words the voice is handed for a written line: its script for the ear, converted as a synthesis's words are.
async fn words(
  context: &Context,
  asked: &NewSpeechStream,
  row: &voices::VoiceRow,
) -> Result<String, Refused> {
  let script = spoken::finished_script(&spoken::spoken_script(&asked.text));

  if script.trim().is_empty() {
    return Err(Refused::bad_request("a speech stream says a text; this one has nothing to say"));
  }

  let language = line_language(asked.language.as_deref(), &script, row)?;
  let conversion =
    crate::speech::spoken::converted(context, language, &script)
      .await
      .map_err(|why| match why {
        NotConverted::Table(why) => Refused::failed(why),
        NotConverted::Unfilled(why) => Refused::failed(why),
      })?;

  Ok(crate::speech::spoken::mechanical(&conversion, language).map_err(unspeakable)?.words)
}

// The samples handed on as they come; a sound that breaks off or stands still fails the stream, so no part of a line
// reads as a whole one.
fn handed_on(
  served: Served,
  mut answering: api::Answering,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> {
  let first = Bytes::from(std::mem::take(&mut answering.first));

  futures_util::stream::unfold(Some((Some(first), answering, served)), |state| async move {
    let (first, mut answering, served) = state?;

    if let Some(first) = first {
      return Some((Ok(first), Some((None, answering, served))));
    }

    match answering.next(&served.context.clocks).await {
      Ok(Some(bytes)) => Some((Ok(bytes), Some((None, answering, served)))),
      Ok(None) => None,
      Err(why) => {
        eprintln!("voice: a speech stream was cut after its first sound: {why}");

        Some((Err(std::io::Error::other(why.why)), None))
      }
    }
  })
}
