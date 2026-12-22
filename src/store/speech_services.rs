//! The registered hearing and speech services' rows (`docs/store.md`, `voice_speech_services`).

use sea_orm::{DatabaseConnection, QueryResult, Value};

use super::{StoreError, all, one, run};
use crate::wire::SpeechKind;

/// One registration as the table keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
  pub id: i64,
  pub service: Registration,
  /// The account that registered it for itself; none where it is the platform's.
  pub owner: Option<i64>,
}

/// What a registration says of its service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
  pub kind: SpeechKind,
  /// The key of the form it was registered by.
  pub provider: String,
  pub label: String,
  pub address: String,
  pub model: String,
  /// The voice a speech service speaks in; none on a hearing service.
  pub voice: Option<String>,
  /// Whether everyone may use a platform service.
  pub everyone: bool,
}

const COLUMNS: &str =
  r#""id", "kind", "provider", "label", "address", "model", "voice", "owner", "everyone""#;

fn row_of(row: &QueryResult) -> Result<Row, StoreError> {
  let kind: String = row.try_get("", "kind")?;

  Ok(Row {
    id: row.try_get("", "id")?,
    service: Registration {
      kind: SpeechKind::parse(&kind)
        .ok_or_else(|| StoreError(format!("the voice's database: `{kind}` is no speech service kind")))?,
      provider: row.try_get("", "provider")?,
      label: row.try_get("", "label")?,
      address: row.try_get("", "address")?,
      model: row.try_get("", "model")?,
      voice: row.try_get("", "voice")?,
      everyone: row.try_get("", "everyone")?,
    },
    owner: row.try_get("", "owner")?,
  })
}

fn values(service: &Registration) -> Vec<Value> {
  vec![
    service.kind.as_str().into(),
    service.provider.as_str().into(),
    service.label.as_str().into(),
    service.address.as_str().into(),
    service.model.as_str().into(),
    service.voice.clone().into(),
    service.everyone.into(),
  ]
}

pub async fn get(db: &DatabaseConnection, id: i64) -> Result<Option<Row>, StoreError> {
  one(
    db,
    &format!(r#"SELECT {COLUMNS} FROM "voice_speech_services" WHERE "id" = $1"#),
    vec![id.into()],
  )
  .await?
  .as_ref()
  .map(row_of)
  .transpose()
}

/// The platform's registrations, and `person`'s own where one is named, of `kind` or of both, oldest first.
pub async fn list(
  db: &DatabaseConnection,
  person: Option<i64>,
  kind: Option<SpeechKind>,
) -> Result<Vec<Row>, StoreError> {
  all(
    db,
    &format!(
      r#"SELECT {COLUMNS} FROM "voice_speech_services"
         WHERE ("owner" IS NULL OR "owner" = $1::bigint) AND ($2::text IS NULL OR "kind" = $2::text)
         ORDER BY "id""#
    ),
    vec![person.into(), kind.map(SpeechKind::as_str).into()],
  )
  .await?
  .iter()
  .map(row_of)
  .collect()
}

pub async fn add(
  db: &DatabaseConnection,
  service: &Registration,
  owner: Option<i64>,
  now: i64,
) -> Result<Row, StoreError> {
  let mut values = values(service);
  values.extend([owner.into(), now.into()]);
  let row = one(
    db,
    &format!(
      r#"INSERT INTO "voice_speech_services"
         ("kind", "provider", "label", "address", "model", "voice", "everyone", "owner", "created_at", "changed_at")
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)
         RETURNING {COLUMNS}"#
    ),
    values,
  )
  .await?
  .ok_or_else(|| StoreError("the voice's database: a speech service was not written".to_owned()))?;

  row_of(&row)
}

/// A registration written over, its owner kept; none where it is gone.
pub async fn change(
  db: &DatabaseConnection,
  id: i64,
  service: &Registration,
  now: i64,
) -> Result<Option<Row>, StoreError> {
  let mut values = values(service);
  values.extend([now.into(), id.into()]);

  one(
    db,
    &format!(
      r#"UPDATE "voice_speech_services"
         SET "kind" = $1, "provider" = $2, "label" = $3, "address" = $4, "model" = $5, "voice" = $6,
             "everyone" = $7, "changed_at" = $8
         WHERE "id" = $9
         RETURNING {COLUMNS}"#
    ),
    values,
  )
  .await?
  .as_ref()
  .map(row_of)
  .transpose()
}

pub async fn remove(db: &DatabaseConnection, id: i64) -> Result<(), StoreError> {
  run(db, r#"DELETE FROM "voice_speech_services" WHERE "id" = $1"#, vec![id.into()]).await?;

  Ok(())
}

/// How many registrations an account holds of its own.
pub async fn count_owned(db: &DatabaseConnection, account: i64) -> Result<u64, StoreError> {
  let counted = one(
    db,
    r#"SELECT count(*) AS "held" FROM "voice_speech_services" WHERE "owner" = $1"#,
    vec![account.into()],
  )
  .await?
  .ok_or_else(|| StoreError("the voice's database: the speech services were not counted".to_owned()))?;

  Ok(counted.try_get::<i64>("", "held")?.unsigned_abs())
}

/// Every registration of an account's own deleted; how many there were.
pub async fn remove_owned(db: &DatabaseConnection, account: i64) -> Result<u64, StoreError> {
  run(db, r#"DELETE FROM "voice_speech_services" WHERE "owner" = $1"#, vec![account.into()]).await
}
