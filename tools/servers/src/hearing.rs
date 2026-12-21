//! The hearing corrections' entries (docs/boundary-api.md, 「The hosted tool」): a misheard word set with what was
//! said, every row read, and a row taken off.

use std::path::Path;

use bmo_voice::client::{ClientFailure, VoiceClient};
use bmo_voice::wire::{HearingCorrection, NewHearingCorrection, PageQuery};
use serde_json::Value;

use crate::call::Answer;
use crate::servers::{client_of, failure_text};

/// The entry that writes a row, by its full name.
pub const LEARN_ENTRY: &str = "voice/hearing_learn";

/// The entry that reads the rows.
pub const LEARNED_ENTRY: &str = "voice/hearings_learned";

/// The entry that takes a row off.
pub const FORGET_ENTRY: &str = "voice/hearing_forget";

/// The most rows one page is asked for.
const PAGE_LIMIT: u32 = 1000;

/// What `voice/hearing_learn` is given: the words as the transcriber wrote them and the words that were said.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearnAsked {
  pub heard: String,
  pub meant: String,
}

/// What `voice/hearing_forget` is given: the misheard words of the row.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgetAsked {
  pub heard: String,
}

/// The learning entry's arguments read, or why they do not.
pub fn read_learn_arguments(arguments: &Value) -> Result<LearnAsked, String> {
  let asked: LearnAsked = serde_json::from_value(arguments.clone())
    .map_err(|why| format!("{LEARN_ENTRY} takes what was heard and what was meant: {why}"))?;

  if asked.heard.trim().is_empty() || asked.meant.trim().is_empty() {
    return Err(format!("{LEARN_ENTRY} takes what was heard and what was meant, neither of them empty"));
  }

  Ok(asked)
}

/// The reading entry's arguments: it takes none, so an empty object, or none at all.
pub fn read_learned_arguments(arguments: &Value) -> Result<(), String> {
  match arguments {
    Value::Null => Ok(()),
    Value::Object(given) if given.is_empty() => Ok(()),
    _ => Err(format!("{LEARNED_ENTRY} takes no arguments")),
  }
}

/// The forgetting entry's arguments read, or why they do not.
pub fn read_forget_arguments(arguments: &Value) -> Result<ForgetAsked, String> {
  let asked: ForgetAsked = serde_json::from_value(arguments.clone())
    .map_err(|why| format!("{FORGET_ENTRY} takes the misheard words to forget: {why}"))?;

  if asked.heard.trim().is_empty() {
    return Err(format!("{FORGET_ENTRY} takes the misheard words to forget"));
  }

  Ok(asked)
}

/// A row written, as the call's answer.
pub async fn hearing_learn(settings: &Path, asked: &LearnAsked) -> Answer {
  let client = match client_of(settings) {
    Ok(client) => client,
    Err(why) => return Answer::error(why),
  };

  match client
    .set_hearing_correction(
      asked.heard.trim(),
      &NewHearingCorrection {
        meant: asked.meant.clone(),
      },
    )
    .await
  {
    Ok(row) => Answer::text(format!("learned {} -> {}", row.heard, row.meant)),
    Err(failure) => Answer::error(failure_text(&failure)),
  }
}

// Every row in the order of what was heard, page after page.
async fn learned(client: &VoiceClient) -> Result<Vec<HearingCorrection>, ClientFailure> {
  let mut rows = Vec::new();
  let mut after = None;

  loop {
    let page = client
      .hearing_corrections(&PageQuery {
        after,
        limit: Some(PAGE_LIMIT),
      })
      .await?;

    after = page.items.last().map(|row| row.heard.clone());
    rows.extend(page.items);

    if !page.more || after.is_none() {
      return Ok(rows);
    }
  }
}

/// The rows said as text, one line each.
pub async fn hearings_learned(settings: &Path) -> Answer {
  let client = match client_of(settings) {
    Ok(client) => client,
    Err(why) => return Answer::error(why),
  };

  match learned(&client).await {
    Ok(rows) if rows.is_empty() => Answer::text("nothing is learned yet".to_owned()),
    Ok(rows) => Answer::text(
      rows
        .iter()
        .map(|row| format!("{} -> {} (hits: {})", row.heard, row.meant, row.hit_count))
        .collect::<Vec<_>>()
        .join("\n"),
    ),
    Err(failure) => Answer::error(failure_text(&failure)),
  }
}

/// A row taken off, as the call's answer.
pub async fn hearing_forget(settings: &Path, asked: &ForgetAsked) -> Answer {
  let client = match client_of(settings) {
    Ok(client) => client,
    Err(why) => return Answer::error(why),
  };
  let heard = asked.heard.trim();

  match client.remove_hearing_correction(heard).await {
    Ok(()) => Answer::text(format!("forgot {heard}")),
    Err(failure) => Answer::error(failure_text(&failure)),
  }
}
