//! What the mechanical conversion makes of a line, and the reading of a name set (docs/boundary-api.md, 「The hosted
//! tool」): `voice/convert` asks the engine's conversion route and says its answer as text; `voice/reading_set`
//! writes one row of the voice name table.

use std::path::Path;

use bmo_voice::wire::{NewSpokenConversion, NewVoiceName, SpokenConversion};

use crate::call::Answer;
use crate::servers::{client_of, failure_text};

/// The conversion entry's full name.
pub const CONVERT_ENTRY: &str = "voice/convert";

/// The name table entry's full name.
pub const READING_ENTRY: &str = "voice/reading_set";

/// What `voice/convert` is given: the words as written, the language where the caller names it, and the spoken words
/// the caller wrote where it wrote any.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConvertAsked {
  pub text: String,
  #[serde(default)]
  pub spoken: Option<String>,
  #[serde(default)]
  pub language: Option<String>,
}

/// What `voice/reading_set` is given: a spelling and what each language says in its place.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingAsked {
  pub written: String,
  #[serde(default)]
  pub ko: String,
  #[serde(default)]
  pub en: String,
}

/// The conversion entry's arguments read, or why they do not.
pub fn read_convert_arguments(arguments: &serde_json::Value) -> Result<ConvertAsked, String> {
  let asked: ConvertAsked = serde_json::from_value(arguments.clone())
    .map_err(|why| format!("{CONVERT_ENTRY} takes the text to convert: {why}"))?;

  if asked.text.trim().is_empty() {
    return Err(format!("{CONVERT_ENTRY} takes a text that holds something to say"));
  }

  Ok(asked)
}

/// The name table entry's arguments read, or why they do not.
pub fn read_reading_arguments(arguments: &serde_json::Value) -> Result<ReadingAsked, String> {
  let asked: ReadingAsked = serde_json::from_value(arguments.clone())
    .map_err(|why| format!("{READING_ENTRY} takes a spelling and its readings: {why}"))?;

  if asked.written.trim().is_empty() {
    return Err(format!("{READING_ENTRY} takes the spelling to set a reading for"));
  }

  Ok(asked)
}

/// The conversion said as text: the language, the converted words, each change, each word left and why, what the
/// check found, and the words the voice would be handed.
pub fn conversion_text(made: &SpokenConversion) -> String {
  let changed = if made.changed.is_empty() {
    "nothing".to_owned()
  } else {
    made
      .changed
      .iter()
      .map(|change| format!("{} -> {} ({})", change.written, change.said, rule_name(change)))
      .collect::<Vec<_>>()
      .join("; ")
  };
  let left = if made.left.is_empty() {
    "nothing".to_owned()
  } else {
    made
      .left
      .iter()
      .map(|left| format!("{} ({})", left.written, reason_name(left)))
      .collect::<Vec<_>>()
      .join("; ")
  };

  format!(
    "language: {}\nconverted: {}\nchanged: {changed}\nleft: {left}\nfound: {}\nspoken: {}",
    made.language,
    made.converted,
    made.found.as_deref().unwrap_or("nothing"),
    made.spoken
  )
}

// A rule's name as the wire writes it.
fn rule_name(change: &bmo_voice::wire::Change) -> String {
  serde_json::to_value(change.rule)
    .ok()
    .and_then(|name| name.as_str().map(str::to_owned))
    .unwrap_or_default()
}

// A reason's name as the wire writes it.
fn reason_name(left: &bmo_voice::wire::Left) -> String {
  serde_json::to_value(left.reason)
    .ok()
    .and_then(|name| name.as_str().map(str::to_owned))
    .unwrap_or_default()
}

/// A line converted by the engine with the settings at `settings`, as the call's answer.
pub async fn convert(settings: &Path, asked: &ConvertAsked) -> Answer {
  let client = match client_of(settings) {
    Ok(client) => client,
    Err(why) => return Answer::error(why),
  };
  let made = client
    .convert_spoken(&NewSpokenConversion {
      text: asked.text.clone(),
      spoken: asked.spoken.clone(),
      language: asked.language.clone(),
    })
    .await;

  match made {
    Ok(made) => Answer::text(conversion_text(&made)),
    Err(failure) => Answer::error(failure_text(&failure)),
  }
}

/// A reading written to the voice name table, as the call's answer.
pub async fn reading_set(settings: &Path, asked: &ReadingAsked) -> Answer {
  let client = match client_of(settings) {
    Ok(client) => client,
    Err(why) => return Answer::error(why),
  };

  match client
    .set_voice_name(
      asked.written.trim(),
      &NewVoiceName {
        ko: asked.ko.clone(),
        en: asked.en.clone(),
      },
    )
    .await
  {
    Ok(row) => Answer::text(format!(
      "set {}: Korean {}, English {}",
      row.written,
      if row.ko.is_empty() { "(as written)" } else { &row.ko },
      if row.en.is_empty() { "(as written)" } else { &row.en }
    )),
    Err(failure) => Answer::error(failure_text(&failure)),
  }
}
