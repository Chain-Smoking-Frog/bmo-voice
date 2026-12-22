//! A hearing that names its talk answers who spoke (`docs/boundary-api.md`, 「Spoken talk」): the registered person by
//! key, anyone else as a numbered unknown voice within the talk, and no one where the sound cannot be judged; a hearing
//! without a talk runs no speaker model, and one that cannot tell speakers apart is heard all the same. The speech
//! server is the stand-in of `speech_api`, the speaker model the test model of `voiceprints`.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use bmo_voice::context::Context;
use bmo_voice::http::router;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::briefings::TOKEN;
use super::demands::{self, Answer};
use super::scratch::Scratch;
use super::speech_api::{Server, body_of, posted, served_on_nodes, speech_server};
use super::speech_providers::{self, Says};
use super::voiceprints::{KEY, keyed, learn, send, sound, sound_of};

pub(crate) struct Hearing {
  pub(crate) engine: Router,
  context: Arc<Context>,
}

// The engine with the stand-in speech server behind it, sealing under `key` where one is given and embedding with the
// test model where `model` is.
pub(crate) async fn engine(scratch: &Scratch, key: Option<&str>, model: bool) -> Hearing {
  let at = speech_server(Arc::new(Server::default())).await;
  let (_stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(scratch, at, Some(master), &[]).await;
  let served = keyed(served, key, model);

  Hearing {
    engine: router(served.clone()),
    context: served.context,
  }
}

async fn heard(engine: &Router, talk: &str, wav: Vec<u8>) -> Value {
  let (status, answer) = send(engine, "POST", &format!("/hearings?talk={talk}"), wav).await;

  assert_eq!(status, StatusCode::OK, "{answer}");
  assert_eq!(answer["text"], "heard");

  answer
}

#[tokio::test]
async fn a_hearing_names_the_registered_person_and_numbers_the_voices_it_does_not_know() {
  let scratch = Scratch::new().await;
  let Hearing { engine, .. } = engine(&scratch, Some(KEY), true).await;
  let (own, _) = sound(12.0, 16_000);
  let (other, _) = sound_of(3.0, 16_000, 0.5, 0.9);
  let first = heard(&engine, "room-0", own.clone()).await;
  let body = json!({ "talk": "room-0", "utterances": [first["speaker"]["utterance"]], "consent": "v1" });
  let register = learn(&engine, "tester", body).await;

  assert_eq!(register.0, StatusCode::OK, "{}", register.1);

  // The talk the person was learned in names them from then on.
  assert_eq!(heard(&engine, "room-0", own.clone()).await["speaker"]["key"], "tester");

  let said = heard(&engine, "room-1", own.clone()).await;

  assert_eq!((&said["speaker"]["key"], &said["speaker"]["unknown"]), (&"tester".into(), &Value::Null));
  assert!(said["speaker"]["score"].as_f64().unwrap() > 0.99, "{said}");
  assert_eq!(said["speaker"]["voices"], 1);
  assert!(said["speaker"]["utterance"].as_u64().unwrap() > 0, "{said}");
  assert!(said["timings"]["speakerMs"].is_u64() && said["timings"]["hearMs"].is_u64(), "{said}");

  // A voice nobody registered is an unknown voice, numbered within the talk and the same number every time.
  for _ in 0..2 {
    let said = heard(&engine, "room-1", other.clone()).await;

    assert_eq!(
      (&said["speaker"]["key"], &said["speaker"]["unknown"]),
      (&Value::Null, &1.into()),
      "{said}"
    );
    assert_eq!(said["speaker"]["voices"], 2);
  }

  let elsewhere = heard(&engine, "room-2", other.clone()).await;

  assert_eq!(
    (&elsewhere["speaker"]["unknown"], &elsewhere["speaker"]["voices"]),
    (&1.into(), &1.into())
  );

  // A sound too short, of another rate or that is no WAV is not judged and counts for no voice.
  for sound in [sound(0.8, 16_000).0, sound(3.0, 24_000).0, vec![7; 100]] {
    let said = heard(&engine, "room-1", sound).await;

    assert_eq!(
      (&said["speaker"]["key"], &said["speaker"]["unknown"], &said["speaker"]["score"]),
      (&Value::Null, &Value::Null, &Value::Null),
      "{said}"
    );
    assert_eq!(said["speaker"]["voices"], 2);
    assert_eq!(said["speaker"]["utterance"], Value::Null);
  }

  // A deleted person is never named again.
  assert_eq!(
    send(&engine, "DELETE", "/voiceprints/tester", Vec::new()).await.0,
    StatusCode::NO_CONTENT
  );

  // Nor in the talk that had heard them as theirs.
  assert_eq!(heard(&engine, "room-1", own.clone()).await["speaker"]["key"], Value::Null);

  let gone = heard(&engine, "room-3", own).await;

  assert_eq!(
    (&gone["speaker"]["key"], &gone["speaker"]["unknown"]),
    (&Value::Null, &1.into()),
    "{gone}"
  );
  assert_eq!(gone["speaker"]["score"], Value::Null);
}

#[tokio::test]
async fn a_hearing_without_a_talk_judges_no_speaker_and_a_bad_talk_is_refused() {
  let scratch = Scratch::new().await;
  let Hearing { engine, context } = engine(&scratch, Some(KEY), true).await;
  let (status, plain) = send(&engine, "POST", "/hearings", sound(3.0, 16_000).0).await;

  assert_eq!(status, StatusCode::OK);
  assert!(plain.get("speaker").is_none(), "{plain}");
  assert!(plain["timings"].get("speakerMs").is_none() && plain["timings"].get("speakerFailed").is_none());
  assert_eq!(context.speakers.voices(""), 0);

  for talk in ["", &"t".repeat(65)] {
    let (status, answer) =
      send(&engine, "POST", &format!("/hearings?talk={talk}"), sound(3.0, 16_000).0).await;

    assert_eq!(
      (status, answer["code"].as_str()),
      (StatusCode::BAD_REQUEST, Some("bad-request")),
      "{talk}"
    );
  }
}

#[tokio::test]
async fn a_hearing_where_no_speaker_can_be_told_apart_is_heard_all_the_same() {
  for (key, model, why) in [(Some(KEY), false, "not installed"), (Some(""), true, "print key")] {
    let scratch = Scratch::new().await;
    let Hearing { engine, .. } = engine(&scratch, key, model).await;
    let said = heard(&engine, "room-1", sound(3.0, 16_000).0).await;

    assert!(said.get("speaker").is_none(), "{said}");
    assert!(said["timings"]["speakerFailed"].as_str().unwrap().contains(why), "{said}");
  }
}

#[tokio::test]
async fn a_hearing_through_a_registered_service_asks_no_card_and_keeps_corrections_and_speaker() {
  let scratch = Scratch::new().await;
  let (address, asked) =
    speech_providers::stand(Says::Body(StatusCode::OK, br#"{"text":"the bettor won"}"#.to_vec())).await;
  let speech = speech_server(Arc::new(Server::default())).await;
  let (stand, master) = demands::master(Answer::Granted, vec![]).await;
  let (served, _node) = served_on_nodes(&scratch, speech, Some(master), &[]).await;
  let engine = router(keyed(served, Some(KEY), true));
  let service = json!({
    "kind": "hearing", "provider": "openai-compatible", "label": "ears", "address": address,
    "model": "model-h", "everyone": true,
  });
  let made =
    posted(&engine, "/speech-services", "application/json", service.to_string().into_bytes()).await;

  assert_eq!(made.status(), StatusCode::CREATED);

  let id = serde_json::from_slice::<Value>(&body_of(made).await).expect("it reads")["id"].clone();
  let put = Request::put("/hearing-corrections/bettor")
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("content-type", "application/json")
    .body(Body::from(json!({ "meant": "Beta" }).to_string()))
    .expect("a request");
  assert_eq!(engine.clone().oneshot(put).await.expect("an answer").status(), StatusCode::OK);

  let (wav, _) = sound(3.0, 16_000);
  let (status, heard) =
    send(&engine, "POST", &format!("/hearings?talk=room-2&language=ko&service={id}"), wav.clone()).await;

  assert_eq!(status, StatusCode::OK, "{heard}");
  assert_eq!((&heard["text"], &heard["seconds"]), (&json!("the Beta won"), &json!(3.0)));
  assert_eq!(
    (&heard["timings"]["service"], &heard["timings"]["provider"]),
    (&id, &json!("openai-compatible"))
  );
  assert!(heard["timings"]["hearMs"].is_u64() && heard["timings"]["speakerMs"].is_u64(), "{heard}");
  assert_eq!(heard["speaker"]["unknown"], 1);
  assert!(asked.lock().expect("the ledger").is_some());
  assert!(
    stand.given.lock().expect("the cards").is_empty(),
    "a service's hearing asked for a card"
  );

  let (status, refused) = send(&engine, "POST", &format!("/hearings?service={id}"), vec![7]).await;
  assert_eq!((status, &refused["code"]), (StatusCode::BAD_REQUEST, &json!("bad-request")));

  // A hearing that names no service reads no `Owner-Key`, as before.
  let plain = Request::post("/hearings")
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("owner-key", "nobody")
    .header("content-type", "audio/wav")
    .body(Body::from(wav))
    .expect("a request");
  assert_eq!(engine.clone().oneshot(plain).await.expect("an answer").status(), StatusCode::OK);
}
