//! The voice print routes (`docs/boundary-api.md`, 「Voice prints」): the print of a person who consented is learned
//! from what they said in a talk and sealed in the store, read as a registration, and deleted whenever they like.

use std::collections::BTreeSet;
use std::time::Instant;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::live_speech::MOST_TALK;
use super::{Refused, Served, body_of};
use crate::context::Context;
use crate::policy::POLICY;
use crate::speech::speaker::{Rules, Unlearnable, unit};
use crate::store::voiceprints::{self, AddError, Row, Seal};
use crate::wire::{NewLearning, VoicePrint};

/// The most a print's key, and the consent version beside it, may run to.
const MOST_CHARACTERS: usize = 64;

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
pub(super) fn seal_of(context: &Context) -> Result<Seal, String> {
  match context.settings.print_key() {
    Ok(Some(token)) => Ok(Seal::new(&token)),
    Ok(None) => Err("voice prints are not kept: the print key file holds no key".to_owned()),
    Err(why) => Err(format!("voice prints are not kept: {why}")),
  }
}

/// `POST /voiceprints/{key}/learnings`: utterances a talk still keeps, taken into the person's print. A print not yet
/// kept is made with the consent the person gave; an utterance of another person's voice is taken into none.
pub(super) async fn learn(
  State(served): State<Served>,
  Path(key): Path<String>,
  asked: Result<Json<NewLearning>, JsonRejection>,
) -> Result<Json<VoicePrint>, Refused> {
  let NewLearning {
    talk,
    utterances,
    consent,
  } = body_of(asked)?;
  let consent = consent.as_deref().map(str::trim).filter(|consent| !consent.is_empty());

  if !valid_key(&key) {
    return Err(Refused::bad_request(format!(
      "a key is 1 to {MOST_CHARACTERS} letters, digits and `-_.:`"
    )));
  }

  if !(1..=MOST_TALK).contains(&talk.chars().count()) {
    return Err(Refused::bad_request(format!("a talk is named by 1 to {MOST_TALK} characters")));
  }

  if utterances.is_empty() {
    return Err(Refused::bad_request("a learning names at least one utterance"));
  }

  if consent.is_some_and(|consent| consent.chars().count() > MOST_CHARACTERS) {
    return Err(Refused::bad_request(format!(
      "a consent version is at most {MOST_CHARACTERS} characters"
    )));
  }

  let context = &served.context;
  let speakers = &context.speakers;
  let model = &POLICY.speakers.model;
  let seal = seal_of(&served.context).map_err(Refused::failed)?;
  let numbers: BTreeSet<u64> = utterances.into_iter().collect();
  let _writing = speakers.writing().await;
  let addition = speakers.learnable(&talk, &key, &numbers, Rules::policy(), Instant::now()).map_err(
    |why| match why {
      Unlearnable::Gone(number) => Refused::not_found(format!("the talk keeps no utterance {number}")),
      Unlearnable::Others(number) => Refused::new(
        StatusCode::CONFLICT,
        "conflict",
        format!("utterance {number} is another person's voice"),
      ),
    },
  )?;

  // Every utterance named was learned before: the print stands as it is.
  if addition.count == 0 {
    return read(State(served.clone()), Path(key)).await;
  }

  let (row, sum) = voiceprints::add(&context.db, &seal, &key, model, addition, consent).await.map_err(
    |why| match why {
      AddError::Unconsented => Refused::bad_request(
        "a voice print is made only with the consent the person gave: name its version in `consent`",
      ),
      AddError::Unsealed(why) => Refused::failed(why),
      AddError::Store(why) => why.into(),
    },
  )?;

  speakers.enrol(&key, unit(sum)).await;
  speakers.learned(&talk, &key, &numbers, Instant::now());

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
  let _writing = context.speakers.writing().await;

  if voiceprints::delete(&context.db, &key).await? {
    context.speakers.forget(&key).await;

    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("{key} has no voice print")))
}
