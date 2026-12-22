//! The encodings table (`docs/store.md`): one row for each reference recording encoded into a sound, and where that
//! sound stands.

use sea_orm::{DatabaseConnection, Value};

use super::{StoreError, one, run};

/// An encoding taken in.
pub async fn insert(db: &DatabaseConnection, from_wav: &str, at: i64) -> Result<i64, StoreError> {
  let row = one(
    db,
    r#"INSERT INTO "voice_encodings" ("state", "from_wav", "created_at")
       VALUES ('waiting', $1, $2) RETURNING "id""#,
    vec![from_wav.into(), at.into()],
  )
  .await?
  .ok_or_else(|| StoreError("the encoding was not written".to_owned()))?;

  row.try_get("", "id").map_err(StoreError::from)
}

/// An encoding's state.
pub async fn set_state(
  db: &DatabaseConnection,
  id: i64,
  state: &str,
  sound_path: Option<&str>,
) -> Result<(), StoreError> {
  run(
    db,
    r#"UPDATE "voice_encodings" SET "state" = $2, "sound_path" = $3 WHERE "id" = $1"#,
    vec![id.into(), state.into(), sound_path.map_or(Value::String(None), |path| path.into())],
  )
  .await?;

  Ok(())
}
