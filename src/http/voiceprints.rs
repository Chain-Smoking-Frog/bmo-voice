//! The voice print routes (`docs/boundary-api.md`, 「Voice prints」): a person who consented has a print made from their
//! voice and sealed in the store, reads that they are registered, and deletes the print whenever they like.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;

use super::{Refused, Served, query_of};
use crate::policy::POLICY;
use crate::speech::speaker::long_enough;
use crate::speech::turn::{self, SAMPLE_RATE};
use crate::store::voiceprints::{self, Row, Seal};
use crate::wire::VoicePrint;

/// The most a print's key, and the consent version beside it, may run to.
const MOST_CHARACTERS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EnrolQuery {
  consent: Option<String>,
}

fn print_of(row: &Row) -> VoicePrint {
  VoicePrint {
    key: row.key.clone(),
    model: row.model.clone(),
    seconds: row.seconds,
    consented_at: row.consented_at,
  }
}

fn valid_key(key: &str) -> bool {
  (1..=MOST_CHARACTERS).contains(&key.len())
    && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

// The seal the service's print key makes, or why no print can be kept or read.
fn seal_of(served: &Served) -> Result<Seal, Refused> {
  let settings = &served.context.settings;

  match settings.print_key() {
    Ok(Some(token)) => Ok(Seal::new(&token)),
    Ok(None) => Err(Refused::failed("voice prints are not kept: the print key file holds no key")),
    Err(why) => Err(Refused::failed(format!("voice prints are not kept: {why}"))),
  }
}

/// `PUT /voiceprints/{key}?consent=<version>`: the print of a person who consented, made from a 16 kHz mono 16-bit WAV
/// of their voice, sealed and kept in place of any they had. The sound is not kept.
pub(super) async fn enrol(
  State(served): State<Served>,
  Path(key): Path<String>,
  query: Result<Query<EnrolQuery>, QueryRejection>,
  sound: Result<Bytes, BytesRejection>,
) -> Result<Json<VoicePrint>, Refused> {
  let EnrolQuery { consent } = query_of(query)?;
  let consent =
    consent.as_deref().map(str::trim).filter(|consent| !consent.is_empty()).ok_or_else(|| {
      Refused::bad_request(
        "a voice print is kept only with the consent the person gave: name its version in `consent`",
      )
    })?;

  if consent.chars().count() > MOST_CHARACTERS {
    return Err(Refused::bad_request(format!(
      "a consent version is at most {MOST_CHARACTERS} characters"
    )));
  }

  if !valid_key(&key) {
    return Err(Refused::bad_request(format!(
      "a key is 1 to {MOST_CHARACTERS} letters, digits and `-_.:`"
    )));
  }

  let sound = sound.map_err(|why| Refused::bad_request(format!("the sound was not taken: {why}")))?;
  let samples = turn::samples(&sound).map_err(Refused::bad_request)?;
  let speakers = &POLICY.speakers;
  let seconds = samples.len() as f64 / f64::from(SAMPLE_RATE);

  if !long_enough(samples.len(), speakers.enrol_min_seconds) || seconds > speakers.enrol_max_seconds {
    return Err(Refused::bad_request(format!(
      "a voice print is made from {} to {} seconds of a voice; this sound runs {seconds:.1}",
      speakers.enrol_min_seconds, speakers.enrol_max_seconds
    )));
  }

  let context = &served.context;
  let seal = seal_of(&served)?;
  let print = context
    .speakers
    .embed(context.settings.speaker_model_file(), samples)
    .await
    .map_err(Refused::failed)?;
  let (nonce, sealed) = seal.seal(&key, &speakers.model, &print).map_err(Refused::failed)?;
  let now = crate::now_ms();
  let row = Row {
    key: key.clone(),
    model: speakers.model.clone(),
    nonce,
    sealed,
    seconds,
    consent: consent.to_owned(),
    consented_at: now,
    created_at: now,
  };

  voiceprints::put(&context.db, &row).await?;
  context.speakers.enrol(&key, print).await;

  Ok(Json(print_of(&row)))
}

/// `GET /voiceprints/{key}`: that a person is registered, and when they consented. A print made with another model
/// than the policy's is read as no registration.
pub(super) async fn read(
  State(served): State<Served>,
  Path(key): Path<String>,
) -> Result<Json<VoicePrint>, Refused> {
  voiceprints::get(&served.context.db, &key)
    .await?
    .filter(|row| row.model == POLICY.speakers.model)
    .map(|row| Json(print_of(&row)))
    .ok_or_else(|| Refused::not_found(format!("{key} has no voice print")))
}

/// `DELETE /voiceprints/{key}`: a person's print deleted from the store and from memory at once, whatever model made it.
pub(super) async fn delete(
  State(served): State<Served>,
  Path(key): Path<String>,
) -> Result<StatusCode, Refused> {
  let context = &served.context;

  if voiceprints::delete(&context.db, &key).await? {
    context.speakers.forget(&key).await;

    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("{key} has no voice print")))
}
