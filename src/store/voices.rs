//! The voices table's rows, its names and the voice node list (`docs/store.md`; `docs/voice-plan.md`, 「The
//! voices」, 「How names are said」, 「The voice nodes」).

use sea_orm::{DatabaseConnection, QueryResult};
use serde::Deserialize;

use super::{StoreError, all, one, run};
pub use crate::script::reading::VoiceName;

/// The seed names a table first made is given (`data/ko/voice-names.toml`).
const SEEDS: &str = include_str!("../../data/ko/voice-names.toml");

#[derive(Deserialize)]
struct Seeds {
  name: Vec<VoiceName>,
}

/// The seed names, as the data file holds them.
pub fn seeds() -> Vec<VoiceName> {
  toml::from_str::<Seeds>(SEEDS)
    .unwrap_or_else(|why| panic!("data/ko/voice-names.toml does not read: {why}"))
    .name
}

/// One continuation prompt of a voice: the clip it starts from and the words that clip says.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
  pub clip: String,
  pub words: String,
}

/// One trained voice as its row names it: where its weights and its reference clip are, how it is asked to speak,
/// and its continuation prompts by language, Korean first.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceRow {
  pub name: String,
  pub language: String,
  pub set_at: i64,
  pub checkpoint: String,
  pub reference: String,
  pub cfg: f64,
  pub steps: i64,
  pub style: String,
  pub seed: i64,
  pub prompts: Vec<(&'static str, Prompt)>,
  pub by_sentence: bool,
}

/// The engine of a voice folder that holds no `voice.toml`: VoxCPM2's folders carry none.
pub const UNDECLARED_ENGINE: &str = "voxcpm2";

#[derive(Deserialize)]
struct Declared {
  engine: String,
}

impl VoiceRow {
  /// The engine its folder's `voice.toml` names (`docs/voice-plan.md`, 「The voices」): `voxcpm2` where the folder
  /// holds none, and the reason where the file stands but does not read.
  pub fn engine(&self) -> Result<String, String> {
    let file = std::path::Path::new(&self.checkpoint).join("voice.toml");

    match std::fs::read_to_string(&file) {
      Ok(text) => toml::from_str::<Declared>(&text)
        .map(|declared| declared.engine)
        .map_err(|why| format!("{} does not read: {why}", file.display())),
      Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(UNDECLARED_ENGINE.to_owned()),
      Err(why) => Err(format!("{} cannot be read: {why}", file.display())),
    }
  }
}

// The prompt columns of each language, in the order a voice is handed them.
const PROMPT_COLUMNS: [(&str, &str, &str); 2] =
  [("ko", "prompt_clip", "prompt_words"), ("en", "prompt_en_clip", "prompt_en_words")];

fn voice_row(row: &QueryResult) -> Result<VoiceRow, StoreError> {
  let mut prompts = vec![];

  for (language, clip, words) in PROMPT_COLUMNS {
    let clip: String = row.try_get("", clip)?;
    let words: String = row.try_get("", words)?;

    if !clip.is_empty() || !words.is_empty() {
      prompts.push((language, Prompt { clip, words }));
    }
  }

  Ok(VoiceRow {
    name: row.try_get("", "name")?,
    language: row.try_get("", "language")?,
    set_at: row.try_get("", "set_at")?,
    checkpoint: row.try_get("", "checkpoint")?,
    reference: row.try_get("", "reference")?,
    cfg: row.try_get("", "cfg")?,
    steps: row.try_get("", "steps")?,
    style: row.try_get("", "style")?,
    seed: row.try_get("", "seed")?,
    prompts,
    by_sentence: row.try_get::<i64>("", "by_sentence")? == 1,
  })
}

/// Every voice the table holds, in name order.
pub async fn rows(db: &DatabaseConnection) -> Result<Vec<VoiceRow>, StoreError> {
  all(db, r#"SELECT * FROM "voices" ORDER BY "name""#, vec![])
    .await?
    .iter()
    .map(voice_row)
    .collect()
}

/// The voice of a name, or none where the table holds no such voice.
pub async fn voice(db: &DatabaseConnection, name: &str) -> Result<Option<VoiceRow>, StoreError> {
  one(db, r#"SELECT * FROM "voices" WHERE "name" = $1"#, vec![name.into()])
    .await?
    .as_ref()
    .map(voice_row)
    .transpose()
}

/// The names of every voice the table holds, in order.
pub async fn voice_names(db: &DatabaseConnection) -> Result<Vec<String>, StoreError> {
  all(db, r#"SELECT "name" FROM "voices" ORDER BY "name""#, vec![])
    .await?
    .iter()
    .map(|row| row.try_get("", "name").map_err(StoreError::from))
    .collect()
}

/// How the names the voice says are said in each language.
pub async fn said_names(db: &DatabaseConnection) -> Result<Vec<VoiceName>, StoreError> {
  all(
    db,
    r#"SELECT "written"::text AS "written", "ko", "en" FROM "voice_names" ORDER BY "written""#,
    vec![],
  )
  .await?
  .iter()
  .map(|row| {
    Ok(VoiceName {
      written: row.try_get("", "written")?,
      ko: row.try_get("", "ko")?,
      en: row.try_get("", "en")?,
    })
  })
  .collect()
}

/// The names of the table after `after`, in spelling order, at most `limit` of them.
pub async fn said_names_after(
  db: &DatabaseConnection,
  after: Option<&str>,
  limit: i64,
) -> Result<Vec<VoiceName>, StoreError> {
  all(
    db,
    r#"SELECT "written"::text AS "written", "ko", "en" FROM "voice_names"
       WHERE $1::text IS NULL OR "written" > $1::citext ORDER BY "written" LIMIT $2"#,
    vec![after.map(str::to_owned).into(), limit.into()],
  )
  .await?
  .iter()
  .map(|row| {
    Ok(VoiceName {
      written: row.try_get("", "written")?,
      ko: row.try_get("", "ko")?,
      en: row.try_get("", "en")?,
    })
  })
  .collect()
}

/// A name's readings written, the row made where the spelling has none; the row as it stands.
pub async fn set_name(
  db: &DatabaseConnection,
  name: &VoiceName,
  now: i64,
) -> Result<VoiceName, StoreError> {
  let row = one(
    db,
    r#"INSERT INTO "voice_names" ("written", "ko", "en", "set_at") VALUES ($1, $2, $3, $4)
       ON CONFLICT ("written") DO UPDATE SET "ko" = excluded."ko", "en" = excluded."en", "set_at" = excluded."set_at"
       RETURNING "written"::text AS "written", "ko", "en""#,
    vec![name.written.clone().into(), name.ko.clone().into(), name.en.clone().into(), now.into()],
  )
  .await?
  .ok_or_else(|| StoreError("the voice's database: a name's row was not written".to_owned()))?;

  Ok(VoiceName {
    written: row.try_get("", "written")?,
    ko: row.try_get("", "ko")?,
    en: row.try_get("", "en")?,
  })
}

/// A name taken off the table; false where no row had that spelling.
pub async fn remove_name(db: &DatabaseConnection, written: &str) -> Result<bool, StoreError> {
  Ok(run(db, r#"DELETE FROM "voice_names" WHERE "written" = $1::citext"#, vec![written.into()]).await? > 0)
}

/// Every seed name the table was not yet given is given, each once: a row already there is kept as it stands, and a
/// seed given before and since removed is not given again. Answers how many it gave.
pub async fn seed_names(db: &DatabaseConnection, seeds: &[VoiceName], now: i64) -> Result<u64, StoreError> {
  let mut given = 0;

  for seed in seeds {
    given += run(
      db,
      r#"WITH claimed AS (
           INSERT INTO "voice_name_seeds" ("written", "seeded_at") VALUES ($1, $4)
           ON CONFLICT ("written") DO NOTHING RETURNING "written"
         )
         INSERT INTO "voice_names" ("written", "ko", "en", "set_at")
         SELECT "written", $2, $3, $4 FROM claimed
         ON CONFLICT ("written") DO NOTHING"#,
      vec![seed.written.clone().into(), seed.ko.clone().into(), seed.en.clone().into(), now.into()],
    )
    .await?;
  }

  Ok(given)
}

/// The voice node list, the voice's own placement in the order the card arbiter placed it.
pub async fn node_names(db: &DatabaseConnection) -> Result<Vec<String>, StoreError> {
  all(db, r#"SELECT "name" FROM "voice_nodes" ORDER BY "position", "name""#, vec![])
    .await?
    .iter()
    .map(|row| row.try_get("", "name").map_err(StoreError::from))
    .collect()
}
