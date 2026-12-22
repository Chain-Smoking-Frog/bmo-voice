//! The words: names and their readings, hearing corrections, and a text read or converted for the ear.

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;

use super::syntheses::{checked_spoken, unspeakable};
use super::{Refused, Served, body_of, page_size, query_of};
use crate::script::reading::Language;
use crate::script::spoken;
use crate::store::{hearing_corrections, voices};
use crate::wire::{
  HearingCorrection, NewHearingCorrection, NewScriptReading, NewSpokenConversion, NewVoiceName, Page,
  PageQuery, ScriptReading, SpokenConversion, VoiceName,
};

/// The most characters either side of a hearing correction holds.
const MOST_CORRECTION: usize = 64;

/// `POST /script-readings`.
pub(super) async fn create_script_reading(
  State(_served): State<Served>,
  read: Result<Json<NewScriptReading>, JsonRejection>,
) -> Result<Json<ScriptReading>, Refused> {
  let asked = body_of(read)?;

  if let Some(language) = &asked.language
    && Language::parse(language).is_none()
  {
    return Err(Refused::bad_request(format!("there is no language {language}")));
  }

  let script = spoken::spoken_script(&asked.text);
  let sentences = sentences_of(&script);

  Ok(Json(ScriptReading { script, sentences }))
}

/// `POST /spoken-conversions`: what the mechanical conversion makes of a line and the words the voice would be handed,
/// the caller's own where it gave a line that passes the check. It asks no model and keeps nothing.
pub(super) async fn create_spoken_conversion(
  State(served): State<Served>,
  read: Result<Json<NewSpokenConversion>, JsonRejection>,
) -> Result<Json<SpokenConversion>, Refused> {
  let asked = body_of(read)?;
  let script = spoken::finished_script(&spoken::spoken_script(&asked.text));
  let script = if script.trim().is_empty() { asked.text.trim().to_owned() } else { script };
  let language = match asked.language.as_deref() {
    Some(named) => {
      Language::parse(named).ok_or_else(|| Refused::bad_request(format!("there is no language {named}")))?
    }
    None => Language::of_line(&script).unwrap_or(Language::Ko),
  };
  let conversion = crate::speech::spoken::converted(&served.context, language, &script).await.map_err(
    |why| match why {
      crate::speech::spoken::NotConverted::Table(why) => Refused::failed(why),
      crate::speech::spoken::NotConverted::Unfilled(why) => Refused::failed(why),
    },
  )?;
  let made = crate::speech::spoken::mechanical(&conversion, language).map_err(unspeakable)?;
  let said = match asked.spoken.as_deref() {
    Some(given) => checked_spoken(&script, Some(&conversion), given, language)?,
    None => made.words,
  };

  Ok(Json(SpokenConversion {
    language: language.code().to_owned(),
    converted: conversion.line,
    changed: conversion.changed,
    left: conversion.left,
    found: made.found.map(|found| found.to_string()),
    spoken: said,
  }))
}

/// `GET /voice-names`.
pub(super) async fn list_voice_names(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<VoiceName>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let mut items =
    voices::said_names_after(&served.context.db, query.after.as_deref(), limit as i64 + 1).await?;
  let more = items.len() > limit;

  items.truncate(limit);

  Ok(Json(Page { items, more }))
}

// What a reading may not carry: a Korean reading with a roman letter would send its line back to the conversion for
// the very word it was meant to settle, an English reading with Hangul would turn an English line into a Korean one,
// and a row with neither reading says nothing.
fn reading_refusal(ko: &str, en: &str) -> Option<String> {
  if ko.chars().any(|character| character.is_ascii_alphabetic()) {
    return Some(format!("a Korean reading is written without roman letters: {ko}"));
  }

  if crate::script::spoken::holds_korean(en) {
    return Some(format!("an English reading is written without Hangul: {en}"));
  }

  if ko.is_empty() && en.is_empty() {
    return Some("a name with no reading in either language is taken off with DELETE".to_owned());
  }

  None
}

/// `PUT /voice-names/{written}`: the row of a spelling written, made where it has none.
pub(super) async fn set_voice_name(
  State(served): State<Served>,
  Path(written): Path<String>,
  read: Result<Json<NewVoiceName>, JsonRejection>,
) -> Result<Json<VoiceName>, Refused> {
  let asked = body_of(read)?;
  let written = written.trim();
  let (ko, en) = (asked.ko.trim(), asked.en.trim());

  if written.is_empty() {
    return Err(Refused::bad_request("the spelling is empty"));
  }

  if let Some(why) = reading_refusal(ko, en) {
    return Err(Refused::new(StatusCode::UNPROCESSABLE_ENTITY, "refused-reading", why));
  }

  let row = VoiceName {
    written: written.to_owned(),
    ko: ko.to_owned(),
    en: en.to_owned(),
  };

  Ok(Json(voices::set_name(&served.context.db, &row, crate::now_ms() / 1000).await?))
}

/// `DELETE /voice-names/{written}`: the row of a spelling taken off; a seed taken off is not given again.
pub(super) async fn remove_voice_name(
  State(served): State<Served>,
  Path(written): Path<String>,
) -> Result<StatusCode, Refused> {
  if voices::remove_name(&served.context.db, written.trim()).await? {
    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("the table holds no name spelt {written}")))
}

/// `GET /hearing-corrections`.
pub(super) async fn list_hearing_corrections(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<HearingCorrection>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let mut items =
    hearing_corrections::corrections_after(&served.context.db, query.after.as_deref(), limit as i64 + 1)
      .await?;
  let more = items.len() > limit;

  items.truncate(limit);

  Ok(Json(Page { items, more }))
}

// One side of a hearing correction: its words parted by single spaces, neither none nor past the longest kept.
fn correction_words(side: &str, words: &str) -> Result<String, Refused> {
  let words = words.split_whitespace().collect::<Vec<_>>().join(" ");

  match words.chars().count() {
    0 => Err(Refused::bad_request(format!("{side} is empty"))),
    1..=MOST_CORRECTION => Ok(words),
    _ => Err(Refused::bad_request(format!("{side} is longer than {MOST_CORRECTION} characters"))),
  }
}

/// `PUT /hearing-corrections/{heard}`: what was said for a misheard word, its row made where it has none.
pub(super) async fn set_hearing_correction(
  State(served): State<Served>,
  Path(heard): Path<String>,
  read: Result<Json<NewHearingCorrection>, JsonRejection>,
) -> Result<Json<HearingCorrection>, Refused> {
  let asked = body_of(read)?;
  let heard = correction_words("heard", &heard)?;
  let meant = correction_words("meant", &asked.meant)?;

  if heard == meant {
    return Err(Refused::bad_request("heard and meant are the same words"));
  }

  Ok(Json(
    hearing_corrections::set_correction(&served.context.db, &heard, &meant, crate::now_ms()).await?,
  ))
}

/// `DELETE /hearing-corrections/{heard}`.
pub(super) async fn remove_hearing_correction(
  State(served): State<Served>,
  Path(heard): Path<String>,
) -> Result<StatusCode, Refused> {
  let heard = heard.split_whitespace().collect::<Vec<_>>().join(" ");

  if hearing_corrections::remove_correction(&served.context.db, &heard).await? {
    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("no correction is kept for {heard}")))
}

// A script's sentences: the text cut after each end mark that closes a sentence, its own marks kept. A mark
// inside a figure or an address closes nothing.
fn sentences_of(script: &str) -> Vec<String> {
  let mut sentences = Vec::new();
  let mut current = String::new();
  let mut characters = script.chars().peekable();

  while let Some(character) = characters.next() {
    current.push(character);

    let end = matches!(character, '.' | '!' | '?' | '。' | '！' | '？' | '…')
      && characters.peek().is_none_or(|next| next.is_whitespace());

    if end {
      if !current.trim().is_empty() {
        sentences.push(current.trim().to_owned());
      }
      current.clear();
    }
  }

  if !current.trim().is_empty() {
    sentences.push(current.trim().to_owned());
  }

  sentences
}
