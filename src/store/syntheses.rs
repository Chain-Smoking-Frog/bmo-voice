//! The syntheses table (`docs/store.md`): one row for each text handed to the engine, and its state.

use sea_orm::{DatabaseConnection, QueryResult, Value};
use serde::{Deserialize, Serialize};

use super::{StoreError, all, one, run};
use crate::script::convert::{Change, Left};
use crate::wire::{SoundTimings, Synthesis, SynthesisState};

/// Where a synthesis's spoken words came from (`docs/store.md`, `voice_syntheses`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpokenFrom {
  /// The conversion's own words.
  Code,
  /// The words the caller wrote itself.
  Caller,
}

impl SpokenFrom {
  /// The word the column keeps.
  pub fn as_str(self) -> &'static str {
    match self {
      Self::Code => "code",
      Self::Caller => "caller",
    }
  }

  /// The origin a column's word names, or none: a row an earlier review wrote reads as none.
  pub fn parse(word: &str) -> Option<Self> {
    match word {
      "code" => Some(Self::Code),
      "caller" => Some(Self::Caller),
      _ => None,
    }
  }
}

/// What each stage of a line gave, kept with the row that was spoken from it so a word said wrongly is traced to the
/// stage that said it (`docs/store.md`, `voice_syntheses`). A stage that did not run is none; an empty list is a
/// stage that ran and had nothing to say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
  /// The line the mechanical conversion gave back.
  pub converted: Option<String>,
  /// What it changed.
  pub changed: Option<Vec<Change>>,
  /// What it left, and why.
  pub left_words: Option<Vec<Left>>,
  /// What the check of the spoken words found.
  pub found: Option<String>,
  /// Where the spoken words came from.
  pub spoken_from: Option<SpokenFrom>,
}

// A list as the column keeps it: none where its stage did not run, and JSON whether or not it had anything in it.
fn kept<T: Serialize>(list: &Option<Vec<T>>) -> Value {
  match list {
    None => Value::String(None),
    Some(list) => {
      Value::String(Some(Box::new(serde_json::to_string(list).unwrap_or_else(|_| "[]".to_owned()))))
    }
  }
}

// A list read back, refusing a row whose JSON does not read.
fn read<T: for<'de> Deserialize<'de>>(
  column: &str,
  text: Option<String>,
) -> Result<Option<Vec<T>>, StoreError> {
  text
    .map(|text| {
      serde_json::from_str(&text)
        .map_err(|why| StoreError(format!("the {column} of a synthesis do not read: {why}")))
    })
    .transpose()
}

// The timings a row keeps, refusing a row whose JSON does not read.
fn read_timings(text: Option<String>) -> Result<Option<SoundTimings>, StoreError> {
  text
    .map(|text| {
      serde_json::from_str(&text)
        .map_err(|why| StoreError(format!("the timings of a synthesis do not read: {why}")))
    })
    .transpose()
}

/// One row as the table keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
  pub id: i64,
  pub voice_name: String,
  pub text: String,
  pub spoken: Option<String>,
  pub language: Option<String>,
  pub emotion: Option<String>,
  pub key: Option<String>,
  pub asked_by: Option<String>,
  pub service: Option<i64>,
  pub state: SynthesisState,
  pub failure: Option<String>,
  pub record: Record,
  pub duration_ms: Option<i64>,
  pub sound_at: Option<i64>,
  pub timings: Option<SoundTimings>,
  pub created_at: i64,
}

impl Row {
  /// The row as the wire answers it.
  pub fn synthesis(&self) -> Synthesis {
    Synthesis {
      id: self.id,
      voice_name: self.voice_name.clone(),
      text: self.text.clone(),
      spoken: self.spoken.clone(),
      emotion: self.emotion.clone(),
      key: self.key.clone(),
      asked_by: self.asked_by.clone(),
      state: self.state,
      wait: None,
      waiting_on: None,
      failure: self.failure.clone(),
      duration_ms: self.duration_ms,
      sound_at: self.sound_at,
      timings: self.timings.clone(),
      created_at: self.created_at,
    }
  }
}

// A read of the table's rows, every column a row holds, and the rest of the query after them.
macro_rules! selected {
  ($rest:literal) => {
    concat!(
      r#"SELECT "id", "voice_name", "text", "spoken", "language", "emotion", "key", "asked_by", "state", "failure",
         "converted", "changed", "left_words", "found", "spoken_from",
         "duration_ms", "sound_at", "timings", "created_at", "service"
       FROM "voice_syntheses" "#,
      $rest
    )
  };
}

fn row_of(row: &QueryResult) -> Result<Row, StoreError> {
  let state: String = row.try_get("", "state")?;
  let state = SynthesisState::parse(&state)
    .ok_or_else(|| StoreError(format!("a synthesis is {state}, which is no state")))?;
  let spoken_from: Option<String> = row.try_get("", "spoken_from")?;
  let spoken_from = spoken_from.as_deref().and_then(SpokenFrom::parse);

  Ok(Row {
    id: row.try_get("", "id")?,
    voice_name: row.try_get("", "voice_name")?,
    text: row.try_get("", "text")?,
    spoken: row.try_get("", "spoken")?,
    language: row.try_get("", "language")?,
    emotion: row.try_get("", "emotion")?,
    key: row.try_get("", "key")?,
    asked_by: row.try_get("", "asked_by")?,
    service: row.try_get("", "service")?,
    state,
    failure: row.try_get("", "failure")?,
    record: Record {
      converted: row.try_get("", "converted")?,
      changed: read("changed", row.try_get("", "changed")?)?,
      left_words: read("left_words", row.try_get("", "left_words")?)?,
      found: row.try_get("", "found")?,
      spoken_from,
    },
    duration_ms: row.try_get("", "duration_ms")?,
    sound_at: row.try_get("", "sound_at")?,
    timings: read_timings(row.try_get("", "timings")?)?,
    created_at: row.try_get("", "created_at")?,
  })
}

/// What taking a synthesis in came to: a new row, or the row its key already names, which nothing new was taken in for.
#[derive(Debug)]
pub enum Taken {
  New(i64),
  Held(Box<Row>),
}

/// A synthesis as it is taken in: its written words, its spoken words where the caller gave them, how it is said, and
/// the caller's key and asker where it named them.
#[derive(Clone, Copy, Debug)]
pub struct Asked<'a> {
  pub voice_name: &'a str,
  pub text: &'a str,
  pub spoken: Option<&'a str>,
  pub language: &'a str,
  pub emotion: Option<&'a str>,
  pub key: Option<&'a str>,
  pub asked_by: Option<&'a str>,
  /// The registered speech service that says it, its voice's speech API where none.
  pub service: Option<i64>,
  pub at: i64,
}

/// A synthesis taken in, waiting to be spoken; or, where its key is held by a synthesis that has not failed, that
/// synthesis, the table left as it stood (`docs/boundary-api.md`, 「Syntheses」).
pub async fn insert(db: &DatabaseConnection, asked: &Asked<'_>) -> Result<Taken, StoreError> {
  let nullable = |value: Option<&str>| value.map_or(Value::String(None), Into::into);
  let row = one(
    db,
    r#"INSERT INTO "voice_syntheses"
         ("voice_name", "text", "spoken", "language", "emotion", "key", "asked_by", "state", "created_at", "service")
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
       ON CONFLICT ("key") WHERE "key" IS NOT NULL AND "state" <> 'failed' DO NOTHING
       RETURNING "id""#,
    vec![
      asked.voice_name.into(),
      asked.text.into(),
      nullable(asked.spoken),
      asked.language.into(),
      nullable(asked.emotion),
      nullable(asked.key),
      nullable(asked.asked_by),
      SynthesisState::Waiting.as_str().into(),
      asked.at.into(),
      asked.service.map_or(Value::BigInt(None), Into::into),
    ],
  )
  .await?;

  if let Some(row) = row {
    return Ok(Taken::New(row.try_get("", "id").map_err(StoreError::from)?));
  }

  let key = asked.key.ok_or_else(|| StoreError("the synthesis was not written".to_owned()))?;

  keyed(db, key)
    .await?
    .map(|row| Taken::Held(Box::new(row)))
    .ok_or_else(|| StoreError(format!("the key {key} was held, and then by no synthesis")))
}

/// The synthesis a key names that has not failed, or none.
pub async fn keyed(db: &DatabaseConnection, key: &str) -> Result<Option<Row>, StoreError> {
  one(
    db,
    selected!(r#"WHERE "key" = $1 AND "state" <> 'failed' ORDER BY "id" DESC LIMIT 1"#),
    vec![key.into()],
  )
  .await?
  .as_ref()
  .map(row_of)
  .transpose()
}

/// One synthesis, or none where the table holds no such row.
pub async fn get(db: &DatabaseConnection, id: i64) -> Result<Option<Row>, StoreError> {
  one(db, selected!(r#"WHERE "id" = $1"#), vec![id.into()])
    .await?
    .as_ref()
    .map(row_of)
    .transpose()
}

/// Every synthesis not yet ended, `waiting` or `speaking`, oldest first.
pub async fn unfinished(db: &DatabaseConnection) -> Result<Vec<Row>, StoreError> {
  all(db, selected!(r#"WHERE "state" IN ('waiting', 'speaking') ORDER BY "id""#), vec![])
    .await?
    .iter()
    .map(row_of)
    .collect()
}

/// A synthesis's spoken words, once they stand.
pub async fn set_spoken(db: &DatabaseConnection, id: i64, spoken: &str) -> Result<(), StoreError> {
  run(
    db,
    r#"UPDATE "voice_syntheses" SET "spoken" = $2 WHERE "id" = $1"#,
    vec![id.into(), spoken.into()],
  )
  .await?;

  Ok(())
}

/// What each stage of a line gave, kept with its row (`docs/store.md`, `voice_syntheses`). The whole record is
/// written in the one statement, so no row stands with a stage's part half kept.
pub async fn set_record(db: &DatabaseConnection, id: i64, record: &Record) -> Result<(), StoreError> {
  let origin = record.spoken_from.map_or(Value::String(None), |origin| origin.as_str().into());

  run(
    db,
    r#"UPDATE "voice_syntheses"
          SET "converted" = $2, "changed" = $3, "left_words" = $4, "found" = $5, "spoken_from" = $6
        WHERE "id" = $1"#,
    vec![
      id.into(),
      record.converted.clone().map_or(Value::String(None), Into::into),
      kept(&record.changed),
      kept(&record.left_words),
      record.found.clone().map_or(Value::String(None), Into::into),
      origin,
    ],
  )
  .await?;

  Ok(())
}

/// A synthesis's state, and how long its sound runs where it is done. Only a synthesis not yet ended, `waiting` or
/// `speaking`, moves; answers whether it moved, which it does not once it ended, a stopped one among them.
pub async fn set_state(
  db: &DatabaseConnection,
  id: i64,
  state: SynthesisState,
  duration_ms: Option<i64>,
) -> Result<bool, StoreError> {
  let moved = run(
    db,
    r#"UPDATE "voice_syntheses" SET "state" = $2, "duration_ms" = $3
       WHERE "id" = $1 AND "state" IN ('waiting', 'speaking')"#,
    vec![id.into(), state.as_str().into(), Value::BigInt(duration_ms)],
  )
  .await?;

  Ok(moved > 0)
}

/// A synthesis ended `failed` with the reason it failed, in the one write. Only a synthesis not yet ended moves;
/// answers whether it moved, which it does not once it ended, a stopped one among them.
pub async fn fail(db: &DatabaseConnection, id: i64, failure: &str) -> Result<bool, StoreError> {
  let moved = run(
    db,
    r#"UPDATE "voice_syntheses" SET "state" = $2, "failure" = $3
       WHERE "id" = $1 AND "state" IN ('waiting', 'speaking')"#,
    vec![id.into(), SynthesisState::Failed.as_str().into(), failure.into()],
  )
  .await?;

  Ok(moved > 0)
}

/// A synthesis's first sound: when it stood and what each stage took up to it. Only a synthesis not yet ended takes
/// it, once; answers whether it did.
pub async fn set_sounding(
  db: &DatabaseConnection,
  id: i64,
  at: i64,
  timings: &SoundTimings,
) -> Result<bool, StoreError> {
  let text = serde_json::to_string(timings).map_err(|why| StoreError(format!("the timings: {why}")))?;
  let moved = run(
    db,
    r#"UPDATE "voice_syntheses" SET "sound_at" = $2, "timings" = $3
       WHERE "id" = $1 AND "state" IN ('waiting', 'speaking') AND "sound_at" IS NULL"#,
    vec![id.into(), at.into(), text.into()],
  )
  .await?;

  Ok(moved > 0)
}
