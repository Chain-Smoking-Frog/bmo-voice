//! The voice print routes and the store behind them (`docs/boundary-api.md`, 「Voice prints」): a print is learned from
//! what a talk heard, made only with a consent, sealed so that its bytes are not the embeddings', read back as the fact
//! of the registration alone, and gone from the store and from memory once deleted.

use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::policy::POLICY;
use bmo_voice::speech::speaker::{Rules, unit};
use bmo_voice::store::voiceprints::{self, AddError, Addition, Row, Seal};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::{TOKEN, served_with};
use super::scratch::Scratch;
use super::support::lay_onnx_runtime;

pub(crate) const KEY: &str = "voice-print-key";

// The model the tests embed with: it answers the first 192 samples of a sound, so a print can be told in advance.
fn model_bytes() -> Vec<u8> {
  std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/speaker-first-samples.onnx"))
    .expect("the model")
}

struct Stand {
  engine: Router,
  context: Arc<Context>,
}

// The served engine sealing under `key` where one is given and embedding with the test model where `model` is.
pub(crate) fn keyed(mut served: Served, key: Option<&str>, model: bool) -> Served {
  let context = Arc::get_mut(&mut served.context).expect("the context stands alone");

  context.settings.print_key_file = Some("voice-print.key".to_owned());

  if let Some(key) = key {
    std::fs::write(context.settings.env_file("voice-print.key"), key).expect("the key is written");
  }

  if model {
    lay_onnx_runtime();

    let file = context.settings.speaker_model_file();

    std::fs::create_dir_all(file.parent().expect("a folder")).expect("the folder is made");
    std::fs::write(file, model_bytes()).expect("the model is placed");
  }

  served
}

// The routes over a store of the test's own.
async fn stand(scratch: &Scratch, key: Option<&str>, model: bool) -> Stand {
  let served = keyed(served_with(scratch, None, None, Clocks::default()).await, key, model);

  Stand {
    engine: router(served.clone()),
    context: served.context,
  }
}

// A 16-bit mono WAV of `seconds` of a two-tone sound, with the samples it holds as the model hears them.
pub(crate) fn sound(seconds: f64, rate: u32) -> (Vec<u8>, Vec<f32>) {
  sound_of(seconds, rate, 0.013, 0.171)
}

// The same, its two tones at `low` and `high` radians a sample.
pub(crate) fn sound_of(seconds: f64, rate: u32, low: f64, high: f64) -> (Vec<u8>, Vec<f32>) {
  let spec = hound::WavSpec {
    channels: 1,
    sample_rate: rate,
    bits_per_sample: 16,
    sample_format: hound::SampleFormat::Int,
  };
  let mut bytes = std::io::Cursor::new(Vec::new());
  let mut writer = hound::WavWriter::new(&mut bytes, spec).expect("a WAV");
  let mut heard = Vec::new();

  for at in 0..(seconds * f64::from(rate)) as usize {
    let sample = ((at as f64 * low).sin() * 9_000.0 + (at as f64 * high).sin() * 5_000.0) as i16;

    writer.write_sample(sample).expect("a sample");
    heard.push(f32::from(sample) / 32_768.0);
  }

  writer.finalize().expect("the WAV ends");

  (bytes.into_inner(), heard)
}

pub(crate) async fn send(engine: &Router, method: &str, uri: &str, body: Vec<u8>) -> (StatusCode, Value) {
  let request = Request::builder()
    .method(method)
    .uri(uri)
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("accept", "application/json")
    .header("content-type", "audio/wav")
    .body(Body::from(body))
    .expect("a request");
  let answer = engine.clone().oneshot(request).await.expect("an answer");
  let status = answer.status();
  let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

// A learning sent as its JSON body.
pub(crate) async fn learn(engine: &Router, key: &str, body: Value) -> (StatusCode, Value) {
  let request = Request::builder()
    .method("POST")
    .uri(format!("/voiceprints/{key}/learnings"))
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("content-type", "application/json")
    .body(Body::from(body.to_string()))
    .expect("a request");
  let answer = engine.clone().oneshot(request).await.expect("an answer");
  let status = answer.status();
  let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

// An utterance of `seconds` judged into `talk`, its embedding the unit vector on `axis`; its number.
fn said(stand: &Stand, talk: &str, axis: usize, seconds: f64) -> u64 {
  let mut embedding = vec![0.0; 4];

  embedding[axis] = 1.0;

  stand
    .context
    .speakers
    .judge(talk, &[], &embedding, seconds, Rules::policy(), Instant::now())
    .utterance
}

async fn rows(stand: &Stand) -> usize {
  voiceprints::of_model(&stand.context.db, &POLICY.speakers.model)
    .await
    .expect("the rows")
    .len()
}

#[tokio::test]
async fn a_print_is_made_from_what_a_talk_heard_added_to_and_deleted() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), false).await;
  let (first, second) = (said(&stand, "talk", 0, 2.0), said(&stand, "talk", 0, 3.0));
  let body = json!({ "talk": "talk", "utterances": [first, first], "consent": "spoken-v1" });
  let (status, made) = learn(&stand.engine, "tester", body).await;

  assert_eq!(status, StatusCode::OK, "{made}");
  assert_eq!(
    (made["key"].as_str(), made["model"].as_str(), made["seconds"].as_f64()),
    (Some("tester"), Some(POLICY.speakers.model.as_str()), Some(2.0))
  );
  assert!(made["consentedAt"].as_i64().expect("consentedAt") > 0);
  assert_eq!(
    made.as_object().expect("an object").len(),
    4,
    "nothing of the print is answered: {made}"
  );
  assert_eq!(
    send(&stand.engine, "GET", "/voiceprints/tester", Vec::new()).await,
    (StatusCode::OK, made)
  );

  let row = voiceprints::get(&stand.context.db, "tester").await.unwrap().expect("the row");

  // An utterance already learned adds nothing; a new one is added with no consent named again.
  let body = json!({ "talk": "talk", "utterances": [first, second] });
  let (status, added) = learn(&stand.engine, "tester", body.clone()).await;

  assert_eq!((status, added["seconds"].as_f64()), (StatusCode::OK, Some(5.0)), "{added}");
  assert_eq!(learn(&stand.engine, "tester", body).await, (StatusCode::OK, added));

  let again = voiceprints::get(&stand.context.db, "tester").await.unwrap().expect("the row");

  assert_eq!((again.count, again.consent.as_str()), (2, "spoken-v1"));
  assert_eq!((again.consented_at, again.created_at), (row.consented_at, row.created_at));
  assert_ne!(again.nonce, row.nonce);
  assert_eq!(Seal::new(KEY).open(&again).unwrap(), [2.0, 0.0, 0.0, 0.0]);

  // The row holds the ciphertext of the sum, never the sum.
  let plain: Vec<u8> = [2.0_f32, 0.0, 0.0, 0.0].iter().flat_map(|value| value.to_le_bytes()).collect();

  assert_eq!(again.sealed.len(), plain.len() + 16);
  assert_ne!(&again.sealed[..plain.len()], plain.as_slice());

  assert_eq!(
    send(&stand.engine, "DELETE", "/voiceprints/tester", Vec::new()).await.0,
    StatusCode::NO_CONTENT
  );
  assert_eq!(
    send(&stand.engine, "GET", "/voiceprints/tester", Vec::new()).await.0,
    StatusCode::NOT_FOUND
  );
  assert_eq!(
    send(&stand.engine, "DELETE", "/voiceprints/tester", Vec::new()).await.0,
    StatusCode::NOT_FOUND
  );
  assert_eq!(rows(&stand).await, 0);

  // What the talk heard of a deleted person is gone with them.
  let body = json!({ "talk": "talk", "utterances": [second], "consent": "spoken-v1" });

  assert_eq!(learn(&stand.engine, "tester", body).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_learning_is_refused_without_a_consent_an_utterance_kept_or_of_anothers_voice() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), false).await;
  let (own, other) = (said(&stand, "talk", 0, 2.0), said(&stand, "talk", 1, 2.0));
  let named = |utterances: Value| json!({ "talk": "talk", "utterances": utterances, "consent": "v1" });
  let cases = [
    ("no consent", "tester", json!({ "talk": "talk", "utterances": [own] })),
    (
      "an empty consent",
      "tester",
      json!({ "talk": "talk", "utterances": [own], "consent": " " }),
    ),
    (
      "a long consent",
      "tester",
      json!({ "talk": "talk", "utterances": [own], "consent": "v".repeat(65) }),
    ),
    ("no utterance", "tester", named(json!([]))),
    ("no talk", "tester", json!({ "talk": "", "utterances": [own], "consent": "v1" })),
    ("a key with a slash", "a%2Fb", named(json!([own]))),
  ];

  for (what, key, body) in cases {
    let (status, answer) = learn(&stand.engine, key, body).await;

    assert_eq!(
      (status, answer["code"].as_str()),
      (StatusCode::BAD_REQUEST, Some("bad-request")),
      "{what}: {answer}"
    );
  }

  let (status, answer) = learn(&stand.engine, "tester", named(json!([own, 99]))).await;

  assert_eq!(
    (status, answer["code"].as_str()),
    (StatusCode::NOT_FOUND, Some("not-found")),
    "{answer}"
  );
  assert_eq!(rows(&stand).await, 0);

  assert_eq!(learn(&stand.engine, "tester", named(json!([own]))).await.0, StatusCode::OK);

  let (status, answer) = learn(&stand.engine, "sender:9", named(json!([other, own]))).await;

  assert_eq!((status, answer["code"].as_str()), (StatusCode::CONFLICT, Some("conflict")), "{answer}");
  assert_eq!(rows(&stand).await, 1);
}

#[tokio::test]
async fn without_a_print_key_nothing_is_kept_and_a_print_is_still_deleted() {
  for key in [None, Some("")] {
    let scratch = Scratch::new().await;
    let stand = stand(&scratch, key, false).await;
    let number = said(&stand, "talk", 0, 2.0);
    let body = json!({ "talk": "talk", "utterances": [number], "consent": "v1" });
    let (status, answer) = learn(&stand.engine, "tester", body).await;

    assert_eq!(
      (status, answer["code"].as_str()),
      (StatusCode::INTERNAL_SERVER_ERROR, Some("failed")),
      "{answer}"
    );
    assert_eq!(rows(&stand).await, 0);

    stand
      .context
      .db
      .execute_unprepared(
        "INSERT INTO voice_prints (key, model, nonce, sealed, seconds, consent, consented_at, created_at) \
         VALUES ('tester', 'm', '\\x00', '\\x00', 1, 'v1', 1, 1)",
      )
      .await
      .unwrap();

    assert_eq!(
      send(&stand.engine, "DELETE", "/voiceprints/tester", Vec::new()).await.0,
      StatusCode::NO_CONTENT
    );
  }
}

fn one(value: f32) -> Addition {
  Addition {
    sum: vec![value, 0.0],
    count: 1,
    seconds: 1.0,
  }
}

#[tokio::test]
async fn a_print_of_another_model_is_no_registration_and_is_made_anew_with_a_consent() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), false).await;
  let (db, seal, model) = (&stand.context.db, Seal::new(KEY), POLICY.speakers.model.as_str());

  voiceprints::add(db, &seal, "tester", "another-model", one(1.0), Some("v1"))
    .await
    .unwrap();
  db.execute_unprepared("UPDATE voice_prints SET consented_at = 1, created_at = 1")
    .await
    .unwrap();

  assert_eq!(
    send(&stand.engine, "GET", "/voiceprints/tester", Vec::new()).await.0,
    StatusCode::NOT_FOUND
  );
  assert!(matches!(
    voiceprints::add(db, &seal, "tester", model, one(0.5), None).await,
    Err(AddError::Unconsented)
  ));

  let (row, sum) = voiceprints::add(db, &seal, "tester", model, one(0.5), Some("v2")).await.unwrap();

  assert_eq!((row.consent.as_str(), row.count, row.created_at), ("v2", 1, 1));
  assert!(row.consented_at > 1);
  assert_eq!(sum, [0.5, 0.0]);
  assert_eq!(rows(&stand).await, 1);
}

#[tokio::test]
async fn two_additions_at_once_are_both_kept() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), false).await;
  let (db, seal) = (&stand.context.db, Seal::new(KEY));
  let add = || voiceprints::add(db, &seal, "tester", "m", one(1.0), Some("v1"));
  let (first, second) = tokio::join!(add(), add());

  first.unwrap();
  second.unwrap();

  let row = voiceprints::get(db, "tester").await.unwrap().expect("the row");

  assert_eq!((row.count, row.seconds), (2, 2.0));
  assert_eq!(seal.open(&row).unwrap(), [2.0, 0.0]);
}

#[test]
fn a_print_opens_only_under_its_key_for_its_person_and_its_model() {
  let seal = Seal::new(KEY);
  let print = vec![0.25_f32, -0.5, 0.75];
  let (nonce, sealed) = seal.seal("tester", "m", &print).unwrap();
  let row = Row {
    key: "tester".into(),
    model: "m".into(),
    nonce,
    sealed,
    seconds: 1.0,
    count: 1,
    consent: "v1".into(),
    consented_at: 1,
    created_at: 1,
  };

  assert_eq!(seal.open(&row).unwrap(), print);
  assert_ne!(seal.seal("tester", "m", &print).unwrap(), (row.nonce.clone(), row.sealed.clone()));
  assert!(Seal::new("another key").open(&row).is_err());
  assert!(
    seal
      .open(&Row {
        key: "other".into(),
        ..row.clone()
      })
      .is_err()
  );
  assert!(
    seal
      .open(&Row {
        model: "n".into(),
        ..row.clone()
      })
      .is_err()
  );
  assert!(
    seal
      .open(&Row {
        nonce: vec![0; 3],
        ..row
      })
      .is_err()
  );
}

#[tokio::test]
async fn the_registered_people_are_read_once_kept_in_memory_and_dropped_at_a_delete() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), true).await;
  let (seal, model) = (Seal::new(KEY), POLICY.speakers.model.as_str());
  let keys = async || -> Vec<String> {
    stand
      .context
      .speakers
      .enrolled(&stand.context.db, &seal, model)
      .await
      .unwrap()
      .into_iter()
      .map(|one| one.key)
      .collect()
  };

  for (key, model, sealed_under) in
    [("a", model, KEY), ("b", "another-model", KEY), ("c", model, "another key")]
  {
    voiceprints::add(&stand.context.db, &Seal::new(sealed_under), key, model, one(3.0), Some("v1"))
      .await
      .unwrap();
  }

  assert_eq!(keys().await, ["a"], "another model's print and one that does not open are read as none");

  // A print is compared as the unit vector of its sum.
  let held = stand.context.speakers.enrolled(&stand.context.db, &seal, model).await.unwrap();

  assert_eq!(held[0].print, unit(vec![3.0, 0.0]));

  // Held in memory now: a row written behind its back is not read until the route that writes it says so.
  stand.context.db.execute_unprepared("DELETE FROM voice_prints").await.unwrap();
  assert_eq!(keys().await, ["a"]);

  let number = said(&stand, "talk", 0, 2.0);
  let body = json!({ "talk": "talk", "utterances": [number], "consent": "v1" });
  let (status, made) = learn(&stand.engine, "tester", body).await;

  assert_eq!(status, StatusCode::OK, "{made}");
  assert_eq!(keys().await, ["a", "tester"]);

  send(&stand.engine, "DELETE", "/voiceprints/tester", Vec::new()).await;
  assert_eq!(keys().await, ["a"]);
}
