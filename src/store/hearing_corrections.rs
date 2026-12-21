//! The hearing corrections' rows: what the transcriber is known to mishear and the words that were said
//! (`docs/store.md`, `voice_hearing_corrections`).

use sea_orm::{DatabaseConnection, QueryResult};

use super::{StoreError, all, one, run};
use crate::wire::HearingCorrection;

fn correction(row: &QueryResult) -> Result<HearingCorrection, StoreError> {
  Ok(HearingCorrection {
    heard: row.try_get("", "heard")?,
    meant: row.try_get("", "meant")?,
    hit_count: row.try_get("", "hits")?,
    created_at: row.try_get("", "created_at")?,
    last_hit_at: row.try_get("", "last_hit_at")?,
  })
}

/// Every row the table holds, in the order of what was heard.
pub async fn corrections(db: &DatabaseConnection) -> Result<Vec<HearingCorrection>, StoreError> {
  all(
    db,
    r#"SELECT "heard"::text AS "heard", "meant", "hits", "created_at", "last_hit_at"
       FROM "voice_hearing_corrections" ORDER BY "heard""#,
    vec![],
  )
  .await?
  .iter()
  .map(correction)
  .collect()
}

/// The rows after `after`, in the order of what was heard, at most `limit` of them.
pub async fn corrections_after(
  db: &DatabaseConnection,
  after: Option<&str>,
  limit: i64,
) -> Result<Vec<HearingCorrection>, StoreError> {
  all(
    db,
    r#"SELECT "heard"::text AS "heard", "meant", "hits", "created_at", "last_hit_at"
       FROM "voice_hearing_corrections"
       WHERE $1::text IS NULL OR "heard" > $1::citext ORDER BY "heard" LIMIT $2"#,
    vec![after.map(str::to_owned).into(), limit.into()],
  )
  .await?
  .iter()
  .map(correction)
  .collect()
}

/// What was said written for a misheard word, the row made where it has none; the row as it stands, its count and
/// its first moment kept.
pub async fn set_correction(
  db: &DatabaseConnection,
  heard: &str,
  meant: &str,
  now: i64,
) -> Result<HearingCorrection, StoreError> {
  let row = one(
    db,
    r#"INSERT INTO "voice_hearing_corrections" ("heard", "meant", "created_at") VALUES ($1, $2, $3)
       ON CONFLICT ("heard") DO UPDATE SET "meant" = excluded."meant"
       RETURNING "heard"::text AS "heard", "meant", "hits", "created_at", "last_hit_at""#,
    vec![heard.into(), meant.into(), now.into()],
  )
  .await?
  .ok_or_else(|| StoreError("the voice's database: a hearing correction was not written".to_owned()))?;

  correction(&row)
}

/// A row taken off the table; false where nothing was kept for the word.
pub async fn remove_correction(db: &DatabaseConnection, heard: &str) -> Result<bool, StoreError> {
  Ok(
    run(
      db,
      r#"DELETE FROM "voice_hearing_corrections" WHERE "heard" = $1::citext"#,
      vec![heard.into()],
    )
    .await?
      > 0,
  )
}

/// One more hearing a row corrected, at `now`.
pub async fn count_hit(db: &DatabaseConnection, heard: &str, now: i64) -> Result<(), StoreError> {
  run(
    db,
    r#"UPDATE "voice_hearing_corrections" SET "hits" = "hits" + 1, "last_hit_at" = $2 WHERE "heard" = $1::citext"#,
    vec![heard.into(), now.into()],
  )
  .await?;

  Ok(())
}
