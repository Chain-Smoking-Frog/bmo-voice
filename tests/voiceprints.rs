//! The voice print routes and the store behind them (`docs/boundary-api.md`, 「Voice prints」): a print is kept only
//! with a consent, sealed so that its bytes are not the embedding's, read back as the fact of the registration alone,
//! and gone from the store and from memory once deleted.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::http::{Served, router};
use bmo_voice::policy::POLICY;
use bmo_voice::speech::speaker::unit;
use bmo_voice::store::voiceprints::{self, Row, Seal};
use bmo_voice::units::Units;
use sea_orm::ConnectionTrait;
use serde_json::Value;
use tower::ServiceExt;

use super::briefings::{TOKEN, served_with};
use super::scratch::Scratch;

const KEY: &str = "voice-print-key";

// The model the tests embed with: it answers the first 192 samples of a sound, so a print can be told in advance.
fn model_bytes() -> Vec<u8> {
  std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/speaker-first-samples.onnx"))
    .expect("the model")
}

struct Stand {
  engine: Router,
  context: Arc<Context>,
}

// The routes over a store of the test's own, sealing under `key` where one is given and embedding with the test model
// where `model` is.
async fn stand(scratch: &Scratch, key: Option<&str>, model: bool) -> Stand {
  let served = served_with(scratch, None, None, Clocks::default()).await;
  let mut settings = served.context.settings.clone();

  settings.print_key_file = Some("voice-print.key".to_owned());

  if let Some(key) = key {
    std::fs::write(settings.env_file("voice-print.key"), key).expect("the key is written");
  }

  if model {
    let file = settings.speaker_model_file();

    std::fs::create_dir_all(file.parent().expect("a folder")).expect("the folder is made");
    std::fs::write(file, model_bytes()).expect("the model is placed");
  }

  let context = Arc::new(Context {
    units: Units::new(&settings).expect("the units are named"),
    settings,
    db: served.context.db.clone(),
    waits: Default::default(),
    reads: Default::default(),
    clocks: Clocks::default(),
    stops: Default::default(),
    cards: Default::default(),
    sounds: Default::default(),
    turns: Default::default(),
    speakers: Default::default(),
  });

  Stand {
    engine: router(Served {
      context: context.clone(),
      ..served
    }),
    context,
  }
}

// A 16-bit mono WAV of `seconds` of a two-tone sound, with the samples it holds as the model hears them.
fn sound(seconds: f64, rate: u32) -> (Vec<u8>, Vec<f32>) {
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
    let sample = ((at as f64 * 0.013).sin() * 9_000.0 + (at as f64 * 0.171).sin() * 5_000.0) as i16;

    writer.write_sample(sample).expect("a sample");
    heard.push(f32::from(sample) / 32_768.0);
  }

  writer.finalize().expect("the WAV ends");

  (bytes.into_inner(), heard)
}

async fn send(engine: &Router, method: &str, uri: &str, body: Vec<u8>) -> (StatusCode, Value) {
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

async fn rows(stand: &Stand) -> usize {
  voiceprints::of_model(&stand.context.db, &POLICY.speakers.model)
    .await
    .expect("the rows")
    .len()
}

#[tokio::test]
async fn a_person_who_consented_is_registered_read_as_registered_and_deleted() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), true).await;
  let (wav, heard) = sound(12.0, 16_000);
  let (status, put) = send(&stand.engine, "PUT", "/voiceprints/tester?consent=v1", wav).await;

  assert_eq!(status, StatusCode::OK, "{put}");
  assert_eq!(
    (put["key"].as_str(), put["model"].as_str()),
    (Some("tester"), Some(POLICY.speakers.model.as_str()))
  );
  assert!((put["seconds"].as_f64().expect("seconds") - 12.0).abs() < 0.01);
  assert!(put["consentedAt"].as_i64().expect("consentedAt") > 0);
  assert_eq!(put.as_object().expect("an object").len(), 4, "nothing of the print is answered: {put}");

  let (status, read) = send(&stand.engine, "GET", "/voiceprints/tester", Vec::new()).await;

  assert_eq!((status, &read), (StatusCode::OK, &put));

  // The row holds the ciphertext of the print, never the print.
  let row = voiceprints::get(&stand.context.db, "tester").await.unwrap().expect("the row");
  let print = unit(heard[..192].to_vec());
  let plain: Vec<u8> = print.iter().flat_map(|value| value.to_le_bytes()).collect();

  assert_eq!(row.consent, "v1");
  assert_eq!(row.sealed.len(), plain.len() + 16);
  assert_ne!(&row.sealed[..plain.len()], plain.as_slice());
  assert!(!row.sealed.windows(16).any(|part| plain.windows(16).any(|plain| plain == part)));
  assert_eq!(Seal::new(KEY).open(&row).unwrap(), print);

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
}

#[tokio::test]
async fn a_print_is_kept_only_with_a_consent_a_key_and_a_sound_of_the_right_length() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), true).await;
  let long_consent = "v".repeat(65);
  let cases = [
    ("no consent", "/voiceprints/tester".to_owned(), sound(12.0, 16_000).0),
    ("an empty consent", "/voiceprints/tester?consent=%20".to_owned(), sound(12.0, 16_000).0),
    (
      "a long consent",
      format!("/voiceprints/tester?consent={long_consent}"),
      sound(12.0, 16_000).0,
    ),
    ("a key with a slash", "/voiceprints/a%2Fb?consent=v1".to_owned(), sound(12.0, 16_000).0),
    ("a sound too short", "/voiceprints/tester?consent=v1".to_owned(), sound(5.0, 16_000).0),
    ("a sound too long", "/voiceprints/tester?consent=v1".to_owned(), sound(61.0, 16_000).0),
    ("another rate", "/voiceprints/tester?consent=v1".to_owned(), sound(12.0, 24_000).0),
    ("no sound", "/voiceprints/tester?consent=v1".to_owned(), Vec::new()),
  ];

  for (what, uri, body) in cases {
    let (status, answer) = send(&stand.engine, "PUT", &uri, body).await;

    assert_eq!(
      (status, answer["code"].as_str()),
      (StatusCode::BAD_REQUEST, Some("bad-request")),
      "{what}: {answer}"
    );
  }

  assert_eq!(rows(&stand).await, 0);
}

#[tokio::test]
async fn without_a_print_key_or_a_model_nothing_is_kept_and_a_print_is_still_deleted() {
  let uri = "/voiceprints/tester?consent=v1";

  for (key, model) in [(None, true), (Some(""), true), (Some(KEY), false)] {
    let scratch = Scratch::new().await;
    let stand = stand(&scratch, key, model).await;
    let (status, answer) = send(&stand.engine, "PUT", uri, sound(12.0, 16_000).0).await;

    assert_eq!(
      (status, answer["code"].as_str()),
      (StatusCode::INTERNAL_SERVER_ERROR, Some("failed")),
      "{answer}"
    );
    assert_eq!(rows(&stand).await, 0);
  }

  let scratch = Scratch::new().await;
  let stand = stand(&scratch, None, false).await;

  stand
    .context
    .db
    .execute_unprepared("INSERT INTO voice_prints VALUES ('tester', 'm', '\\x00', '\\x00', 1, 'v1', 1, 1)")
    .await
    .unwrap();

  assert_eq!(
    send(&stand.engine, "DELETE", "/voiceprints/tester", Vec::new()).await.0,
    StatusCode::NO_CONTENT
  );
}

#[tokio::test]
async fn registering_again_replaces_the_print_and_a_print_of_another_model_is_no_registration() {
  let scratch = Scratch::new().await;
  let stand = stand(&scratch, Some(KEY), true).await;
  let uri = "/voiceprints/tester?consent=v1";

  send(&stand.engine, "PUT", uri, sound(12.0, 16_000).0).await;

  let first = voiceprints::get(&stand.context.db, "tester").await.unwrap().expect("the row");

  stand
    .context
    .db
    .execute_unprepared("UPDATE voice_prints SET consented_at = 1, created_at = 1")
    .await
    .unwrap();
  send(&stand.engine, "PUT", "/voiceprints/tester?consent=v2", sound(20.0, 16_000).0).await;

  let again = voiceprints::get(&stand.context.db, "tester").await.unwrap().expect("the row");

  assert_eq!(rows(&stand).await, 1);
  assert_eq!((again.consent.as_str(), again.created_at), ("v2", 1));
  assert!(again.consented_at > 1 && (again.seconds - 20.0).abs() < 0.01);
  assert_ne!(again.nonce, first.nonce);

  let other = Row {
    key: "other".into(),
    model: "another-model".into(),
    ..again
  };

  voiceprints::put(&stand.context.db, &other).await.unwrap();

  assert_eq!(
    send(&stand.engine, "GET", "/voiceprints/other", Vec::new()).await.0,
    StatusCode::NOT_FOUND
  );
  assert_eq!(rows(&stand).await, 1);
  assert_eq!(
    send(&stand.engine, "DELETE", "/voiceprints/other", Vec::new()).await.0,
    StatusCode::NO_CONTENT
  );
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
    let (nonce, sealed) = Seal::new(sealed_under).seal(key, model, &[1.0]).unwrap();
    let row = Row {
      key: key.into(),
      model: model.into(),
      nonce,
      sealed,
      seconds: 1.0,
      consent: "v1".into(),
      consented_at: 1,
      created_at: 1,
    };

    voiceprints::put(&stand.context.db, &row).await.unwrap();
  }

  assert_eq!(keys().await, ["a"], "another model's print and one that does not open are read as none");

  // Held in memory now: a row written behind its back is not read until the route that writes it says so.
  stand.context.db.execute_unprepared("DELETE FROM voice_prints").await.unwrap();
  assert_eq!(keys().await, ["a"]);

  let (wav, _) = sound(12.0, 16_000);

  let (status, put) = send(&stand.engine, "PUT", "/voiceprints/tester?consent=v1", wav).await;

  assert_eq!(status, StatusCode::OK, "{put}");
  assert_eq!(keys().await, ["a", "tester"]);

  send(&stand.engine, "DELETE", "/voiceprints/tester", Vec::new()).await;
  assert_eq!(keys().await, ["a"]);
}
