//! The providers' connections (`docs/boundary-api.md`, 「A registered speech service」): what each asks of its
//! service and reads of the answer, and the code every way of giving nothing comes to, over stand-in services.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use bmo_voice::context::Clocks;
use bmo_voice::speech::services::address::Clients;
use bmo_voice::speech::services::{Call, Failed, Services};
use bmo_voice::wire::SpeechKind;
use futures_util::StreamExt;
use serde_json::{Value, json};

const KEY: &str = "sentinel-key";

/// What the stand-in was asked: the path and query, the headers and the body.
#[derive(Clone, Default)]
pub(crate) struct Asked {
  target: String,
  headers: HeaderMap,
  body: Vec<u8>,
}

impl Asked {
  pub(crate) fn header(&self, name: &str) -> &str {
    self.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
  }

  pub(crate) fn json(&self) -> Value {
    serde_json::from_slice(&self.body).expect("a JSON body")
  }

  /// Whether the multipart body holds a part of this name and value.
  fn part(&self, name: &str, value: &str) -> bool {
    String::from_utf8_lossy(&self.body).contains(&format!("name=\"{name}\"\r\n\r\n{value}\r\n"))
  }
}

/// How the stand-in answers: a status and a body, or never.
#[derive(Clone)]
pub(crate) enum Says {
  Body(StatusCode, Vec<u8>),
  Nothing,
  /// Headers, and a connection that drops before any body.
  BrokenOff,
  /// A first piece of sound, and nothing after it.
  Stalls(Vec<u8>),
}

#[derive(Clone)]
struct Stand {
  says: Says,
  asked: Arc<Mutex<Option<Asked>>>,
}

async fn answer(State(stand): State<Stand>, request: Request) -> Response {
  let (parts, body) = request.into_parts();
  let asked = Asked {
    target: parts.uri.to_string(),
    headers: parts.headers,
    body: axum::body::to_bytes(body, 1 << 20).await.expect("a body").to_vec(),
  };
  *stand.asked.lock().expect("the ledger") = Some(asked);

  match stand.says {
    Says::Body(status, body) => Response::builder()
      .status(status)
      .header(header::LOCATION, "/elsewhere")
      .body(Body::from(Bytes::from(body)))
      .expect("an answer"),
    Says::Nothing => std::future::pending().await,
    Says::Stalls(first) => Response::new(Body::from_stream(
      futures_util::stream::once(async { Ok::<_, std::io::Error>(Bytes::from(first)) })
        .chain(futures_util::stream::pending()),
    )),
    Says::BrokenOff => Response::new(Body::from_stream(futures_util::stream::once(async {
      // The headers go out while the body is awaited.
      tokio::task::yield_now().await;

      Err::<Bytes, _>(std::io::Error::other("dropped"))
    }))),
  }
}

pub(crate) async fn stand(says: Says) -> (String, Arc<Mutex<Option<Asked>>>) {
  let asked = Arc::new(Mutex::new(None));
  let router = Router::new().fallback(answer).with_state(Stand {
    says,
    asked: asked.clone(),
  });
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));

  tokio::spawn(async move { axum::serve(listener, router).await });

  (address, asked)
}

fn said(status: StatusCode, body: impl Into<Vec<u8>>) -> Says {
  Says::Body(status, body.into())
}

/// The words heard, or the samples spoken whole, by the form `form` at `address`.
async fn exchanged(
  form: &str,
  kind: SpeechKind,
  address: &str,
  language: Option<&str>,
  clocks: &Clocks,
) -> Result<Vec<u8>, Failed> {
  let services = Services::default();
  let clients = Clients::default();
  let (provider, _) = services.form(form).expect("the form stands");
  let call = Call {
    client: clients.of(None, address).expect("the platform's stands anywhere"),
    address,
    model: "model-a",
    key: Some(KEY),
    clocks,
  };

  match kind {
    SpeechKind::Hearing => {
      provider.hear(call, b"RIFF-a-sound".to_vec(), language).await.map(String::into_bytes)
    }
    SpeechKind::Speech => {
      let mut answering = provider.speak(call, "voice x", "a line", language).await?;
      let mut sound = std::mem::take(&mut answering.first);

      while let Some(more) = answering.next(clocks).await.expect("the sound goes on") {
        sound.extend_from_slice(&more);
      }

      Ok(sound)
    }
  }
}

/// A call that succeeds, and what it asked.
async fn asked_of(form: &str, kind: SpeechKind, body: Vec<u8>, language: Option<&str>) -> (Vec<u8>, Asked) {
  let (address, asked) = stand(said(StatusCode::OK, body)).await;
  let read = exchanged(form, kind, &address, language, &Clocks::default()).await.expect("an answer");
  let asked = asked.lock().expect("the ledger").clone().expect("the service was asked");

  (read, asked)
}

fn words(text: &str) -> Vec<u8> {
  json!({ "text": text }).to_string().into_bytes()
}

const SAMPLES: &[u8] = &[1, 0, 2, 0, 3, 0];

#[tokio::test]
async fn an_openai_shaped_service_is_asked_in_its_shape_and_each_form_names_the_language_its_way() {
  let forms = [("openai", "languages[]"), ("groq", "language"), ("openai-compatible", "language")];

  for (form, field) in forms {
    let (heard, asked) = asked_of(form, SpeechKind::Hearing, words("what was said"), Some("ko")).await;

    assert_eq!(heard, b"what was said");
    assert_eq!(asked.target, "/v1/audio/transcriptions");
    assert_eq!(asked.header("authorization"), format!("Bearer {KEY}"));
    assert!(asked.part("model", "model-a") && asked.part(field, "ko"), "{form}");
    assert!(String::from_utf8_lossy(&asked.body).contains("Content-Type: audio/wav\r\n\r\nRIFF-a-sound"));
  }

  let (sound, asked) =
    asked_of("openai-compatible", SpeechKind::Speech, SAMPLES.to_vec(), Some("ko")).await;

  assert_eq!(sound, SAMPLES);
  assert_eq!(asked.target, "/v1/audio/speech");
  assert_eq!(
    asked.json(),
    json!({ "model": "model-a", "voice": "voice x", "input": "a line", "response_format": "pcm" })
  );
}

#[tokio::test]
async fn elevenlabs_is_asked_in_its_shape() {
  let (heard, asked) = asked_of("elevenlabs", SpeechKind::Hearing, words("said"), Some("ko")).await;

  assert_eq!(heard, b"said");
  assert_eq!((asked.target.as_str(), asked.header("xi-api-key")), ("/v1/speech-to-text", KEY));
  assert!(
    asked.part("model_id", "model-a")
      && asked.part("language_code", "ko")
      && asked.part("tag_audio_events", "false")
  );
  assert!(String::from_utf8_lossy(&asked.body).contains("Content-Type: audio/wav\r\n\r\nRIFF-a-sound"));

  let (sound, asked) = asked_of("elevenlabs", SpeechKind::Speech, SAMPLES.to_vec(), Some("ko")).await;

  assert_eq!(sound, SAMPLES);
  assert_eq!(asked.target, "/v1/text-to-speech/voice%20x/stream?output_format=pcm_24000");
  assert_eq!(asked.header("xi-api-key"), KEY);
  assert_eq!(asked.json(), json!({ "text": "a line", "model_id": "model-a", "language_code": "ko" }));
}

#[tokio::test]
async fn deepgram_is_handed_the_wav_and_asked_to_tell_the_language_where_none_is_named() {
  let answer = json!({ "results": { "channels": [{ "alternatives": [{ "transcript": "said" }] }] } });

  for (language, query) in [(Some("ko"), "language=ko"), (None, "detect_language=true")] {
    let body = answer.to_string().into_bytes();
    let (heard, asked) = asked_of("deepgram", SpeechKind::Hearing, body, language).await;

    assert_eq!(heard, b"said");
    assert_eq!(asked.target, format!("/v1/listen?model=model-a&punctuate=true&{query}"));
    assert_eq!(asked.header("authorization"), format!("Token {KEY}"));
    assert_eq!(
      (asked.header("content-type"), asked.body.as_slice()),
      ("audio/wav", &b"RIFF-a-sound"[..])
    );
  }
}

#[tokio::test]
async fn cartesia_is_asked_for_bare_samples() {
  let (sound, asked) = asked_of("cartesia", SpeechKind::Speech, SAMPLES.to_vec(), Some("ko")).await;

  assert_eq!(sound, SAMPLES);
  assert_eq!(asked.target, "/tts/bytes");
  assert_eq!(asked.header("authorization"), format!("Bearer {KEY}"));
  assert_eq!(asked.header("cartesia-version"), "2026-08-14");
  assert_eq!(
    asked.json(),
    json!({
      "model_id": "model-a", "transcript": "a line", "voice": "voice x", "language": "ko",
      "output_format": { "container": "raw", "encoding": "pcm_s16le", "sample_rate": 24_000 },
    })
  );
}

/// Every form with each kind it serves.
fn every_call() -> Vec<(&'static str, SpeechKind)> {
  Services::default()
    .forms()
    .flat_map(|form| form.offers.iter().map(|(kind, _)| (form.key, *kind)))
    .collect()
}

#[tokio::test]
async fn every_provider_tells_each_way_of_giving_nothing_by_its_code() {
  let echoed = format!("bad key {KEY} {}", "x".repeat(400));
  let refusals = [
    (StatusCode::UNAUTHORIZED, "service-key-refused"),
    (StatusCode::FORBIDDEN, "service-key-refused"),
    (StatusCode::TOO_MANY_REQUESTS, "service-over-limit"),
    (StatusCode::INTERNAL_SERVER_ERROR, "service-refused"),
    (StatusCode::TEMPORARY_REDIRECT, "service-refused"),
  ];
  let quick = Clocks {
    speech_answer: Duration::from_millis(100),
    ..Clocks::default()
  };
  // Nothing listens on the discard port.
  let nowhere = "http://[::1]:9";

  for (form, kind) in every_call() {
    let failed = async |says: Says, clocks: &Clocks| {
      let (address, _) = stand(says).await;
      let failed = exchanged(form, kind, &address, None, clocks).await.expect_err("nothing");

      assert!(!failed.said.contains(KEY) && !failed.said.contains(&address), "{form}: {}", failed.said);
      failed
    };

    for (status, code) in refusals {
      let refused = failed(said(status, echoed.clone()), &Clocks::default()).await;

      assert_eq!(refused.code, code, "{form} {kind:?} {status}");
      assert!(refused.said.contains("bad key [key]"), "{}", refused.said);
      assert_eq!(refused.said.chars().count(), 300);
    }

    assert_eq!(failed(Says::Nothing, &quick).await.code, "service-slow", "{form} {kind:?}");

    let unreached = exchanged(form, kind, nowhere, None, &Clocks::default()).await.expect_err("nothing");
    assert_eq!(unreached.code, "service-unreachable", "{form} {kind:?}: {}", unreached.said);
    assert!(!unreached.said.contains(KEY) && !unreached.said.contains("::1"), "{}", unreached.said);

    let broken = failed(Says::BrokenOff, &Clocks::default()).await;
    assert_eq!(broken.code, "service-unreachable", "{form} {kind:?}: {}", broken.said);

    let unfit: &[&[u8]] = match kind {
      SpeechKind::Hearing => &[b"<html>", b"{}", b""],
      SpeechKind::Speech => &[b"{\"error\":\"no\"}", b"RIFF....WAVE", b""],
    };

    for body in unfit {
      let answered = failed(said(StatusCode::OK, *body), &Clocks::default()).await;

      assert_eq!(answered.code, "service-bad-answer", "{form} {kind:?} {body:?}");
    }
  }
}
