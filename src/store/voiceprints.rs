//! The voice prints table (`docs/store.md`, `voice_prints`): one row for each person who consented to be told apart by
//! voice, the print held as the sum of their utterances' embeddings, only as AES-256-GCM ciphertext under a key the
//! service keeps in its own file.

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{AeadCore, Aes256Gcm, Nonce};
use sea_orm::{ConnectionTrait, DatabaseConnection, QueryResult, TransactionTrait};
use sha2::{Digest, Sha256};

use super::{StoreError, all, one, run, statement};

/// One row as the table keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
  pub key: String,
  pub model: String,
  pub nonce: Vec<u8>,
  pub sealed: Vec<u8>,
  pub seconds: f64,
  pub count: i32,
  pub consent: String,
  pub consented_at: i64,
  pub created_at: i64,
}

fn row_of(row: &QueryResult) -> Result<Row, StoreError> {
  Ok(Row {
    key: row.try_get("", "key")?,
    model: row.try_get("", "model")?,
    nonce: row.try_get("", "nonce")?,
    sealed: row.try_get("", "sealed")?,
    seconds: row.try_get("", "seconds")?,
    count: row.try_get("", "count")?,
    consent: row.try_get("", "consent")?,
    consented_at: row.try_get("", "consented_at")?,
    created_at: row.try_get("", "created_at")?,
  })
}

const COLUMNS: &str =
  r#""key", "model", "nonce", "sealed", "seconds", "count", "consent", "consented_at", "created_at""#;

/// What a print takes in: the sum of utterances' unit embeddings, how many they are and how long they run.
#[derive(Clone, Debug, PartialEq)]
pub struct Addition {
  pub sum: Vec<f32>,
  pub count: i32,
  pub seconds: f64,
}

/// Why a print took nothing in.
#[derive(Debug)]
pub enum AddError {
  /// There is no print to add to, and no consent to make one with.
  Unconsented,
  Unsealed(String),
  Store(StoreError),
}

impl From<StoreError> for AddError {
  fn from(why: StoreError) -> Self {
    Self::Store(why)
  }
}

impl From<sea_orm::DbErr> for AddError {
  fn from(why: sea_orm::DbErr) -> Self {
    Self::Store(why.into())
  }
}

/// A person's print with `addition` taken into it, sealed anew: the row as written and the sum it seals. A person with
/// no print that `model` made and `seal` opens has one made where `consent` is given, which keeps when their row was
/// first made; a print that is added to keeps its consent.
pub async fn add(
  db: &DatabaseConnection,
  seal: &Seal,
  key: &str,
  model: &str,
  addition: Addition,
  consent: Option<&str>,
) -> Result<(Row, Vec<f32>), AddError> {
  let tx = db.begin().await?;

  // Held to the transaction's end, so two additions to one key follow each other, its first ones too.
  tx.execute(statement("SELECT pg_advisory_xact_lock(hashtext($1))", vec![key.into()]))
    .await?;

  let held = tx
    .query_one(statement(
      &format!(r#"SELECT {COLUMNS} FROM "voice_prints" WHERE "key" = $1"#),
      vec![key.into()],
    ))
    .await?
    .as_ref()
    .map(row_of)
    .transpose()?;
  let opened = held
    .as_ref()
    .filter(|row| row.model == model)
    .and_then(|row| seal.open(row).ok().map(|sum| (row, sum)))
    .filter(|(_, sum)| sum.len() == addition.sum.len());
  let now = crate::now_ms();
  let (mut row, sum) = match opened {
    Some((row, mut sum)) => {
      sum.iter_mut().zip(&addition.sum).for_each(|(sum, value)| *sum += value);

      let row = Row {
        seconds: row.seconds + addition.seconds,
        count: row.count.saturating_add(addition.count),
        ..row.clone()
      };

      (row, sum)
    }
    None => {
      let consent = consent.ok_or(AddError::Unconsented)?;
      let row = Row {
        key: key.to_owned(),
        model: model.to_owned(),
        nonce: Vec::new(),
        sealed: Vec::new(),
        seconds: addition.seconds,
        count: addition.count,
        consent: consent.to_owned(),
        consented_at: now,
        created_at: held.as_ref().map_or(now, |held| held.created_at),
      };

      (row, addition.sum)
    }
  };

  (row.nonce, row.sealed) = seal.seal(key, model, &sum).map_err(AddError::Unsealed)?;

  tx.execute(statement(
    &format!(
      r#"INSERT INTO "voice_prints" ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT ("key") DO UPDATE SET "model" = $2, "nonce" = $3, "sealed" = $4, "seconds" = $5,
           "count" = $6, "consent" = $7, "consented_at" = $8"#
    ),
    vec![
      row.key.clone().into(),
      row.model.clone().into(),
      row.nonce.clone().into(),
      row.sealed.clone().into(),
      row.seconds.into(),
      row.count.into(),
      row.consent.clone().into(),
      row.consented_at.into(),
      row.created_at.into(),
    ],
  ))
  .await?;
  tx.commit().await?;

  Ok((row, sum))
}

/// A person's row, or none where they have none.
pub async fn get(db: &DatabaseConnection, key: &str) -> Result<Option<Row>, StoreError> {
  one(
    db,
    &format!(r#"SELECT {COLUMNS} FROM "voice_prints" WHERE "key" = $1"#),
    vec![key.into()],
  )
  .await?
  .as_ref()
  .map(row_of)
  .transpose()
}

/// Every row made with `model`, by key: the people the recogniser of that model tells apart.
pub async fn of_model(db: &DatabaseConnection, model: &str) -> Result<Vec<Row>, StoreError> {
  all(
    db,
    &format!(r#"SELECT {COLUMNS} FROM "voice_prints" WHERE "model" = $1 ORDER BY "key""#),
    vec![model.into()],
  )
  .await?
  .iter()
  .map(row_of)
  .collect()
}

/// A person's row taken off; whether they had one.
pub async fn delete(db: &DatabaseConnection, key: &str) -> Result<bool, StoreError> {
  Ok(run(db, r#"DELETE FROM "voice_prints" WHERE "key" = $1"#, vec![key.into()]).await? > 0)
}

/// The key prints are sealed under: the SHA-256 of the print key file's token.
#[derive(Clone)]
pub struct Seal(Aes256Gcm);

impl std::fmt::Debug for Seal {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Seal(..)")
  }
}

// What a sealed print is bound to, so a row moved to another key or model opens as nothing.
fn bound(key: &str, model: &str) -> Vec<u8> {
  format!("{key}\n{model}").into_bytes()
}

impl Seal {
  /// The seal a token makes.
  pub fn new(token: &str) -> Self {
    let digest = Sha256::digest(token.as_bytes());

    Self(Aes256Gcm::new(&digest))
  }

  /// A print sealed under a nonce of its own, as the row keeps it: the nonce and the ciphertext.
  pub fn seal(&self, key: &str, model: &str, print: &[f32]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let plain: Vec<u8> = print.iter().flat_map(|value| value.to_le_bytes()).collect();
    let sealed = self
      .0
      .encrypt(
        &nonce,
        Payload {
          msg: &plain,
          aad: &bound(key, model),
        },
      )
      .map_err(|_| "the voice print was not sealed".to_owned())?;

    Ok((nonce.to_vec(), sealed))
  }

  /// The print a row holds, opened with this seal.
  pub fn open(&self, row: &Row) -> Result<Vec<f32>, String> {
    let unopened = || format!("the voice print of {} does not open under the print key", row.key);

    if row.nonce.len() != 12 {
      return Err(unopened());
    }

    let plain = self
      .0
      .decrypt(
        Nonce::from_slice(&row.nonce),
        Payload {
          msg: &row.sealed,
          aad: &bound(&row.key, &row.model),
        },
      )
      .map_err(|_| unopened())?;

    Ok(plain.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect())
  }
}
