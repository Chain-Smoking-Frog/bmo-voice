//! Cartesia: `POST /tts/bytes`, the key a bearer.

use futures_util::future::BoxFuture;
use reqwest::Method;
use serde_json::json;

use super::{Call, Failed, Form, Provider, exchange};
use crate::speech::api::Answering;
use crate::wire::SpeechKind;

/// The version of the API the request is written to.
const VERSION: &str = "2026-08-14";

const FORMS: &[Form] = &[Form {
  key: "cartesia",
  name: "Cartesia",
  offers: &[(SpeechKind::Speech, Some("sonic-3.6"))],
  address: Some("https://api.cartesia.ai"),
  key_needed: true,
}];

#[derive(Debug)]
pub(super) struct Cartesia;

impl Provider for Cartesia {
  fn forms(&self) -> &'static [Form] {
    FORMS
  }

  fn speak<'a>(
    &'a self,
    call: Call<'a>,
    voice: &'a str,
    text: &'a str,
    language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<Answering, Failed>> {
    Box::pin(async move {
      let mut body = json!({
        "model_id": call.model,
        "transcript": text,
        "voice": voice,
        "output_format": { "container": "raw", "encoding": "pcm_s16le", "sample_rate": 24_000 },
      });

      if let Some(language) = language {
        body["language"] = language.into();
      }

      let mut request = call
        .client
        .request(Method::POST, format!("{}/tts/bytes", call.address))
        .header("cartesia-version", VERSION)
        .json(&body);

      if let Some(key) = call.key {
        request = request.bearer_auth(key);
      }

      exchange::samples(&call, request).await
    })
  }
}
