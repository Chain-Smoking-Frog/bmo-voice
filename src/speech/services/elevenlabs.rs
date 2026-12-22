//! ElevenLabs: `POST /v1/speech-to-text` and `POST /v1/text-to-speech/{voice}/stream`, the key in `xi-api-key`.

use futures_util::future::BoxFuture;
use reqwest::multipart::Form as Parts;
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde_json::json;

use super::{Call, Failed, Form, Provider, exchange};
use crate::speech::api::Answering;
use crate::wire::SpeechKind;

const FORMS: &[Form] = &[Form {
  key: "elevenlabs",
  name: "ElevenLabs",
  offers: &[
    (SpeechKind::Hearing, Some("scribe_v3")),
    (SpeechKind::Speech, Some("eleven_flash_v2_5")),
  ],
  address: Some("https://api.elevenlabs.io"),
  key_needed: true,
}];

#[derive(Debug)]
pub(super) struct ElevenLabs;

#[derive(Deserialize)]
struct Heard {
  text: String,
}

fn post(call: &Call<'_>, path: &str) -> RequestBuilder {
  let request = call.client.request(Method::POST, format!("{}{path}", call.address));

  match call.key {
    Some(key) => request.header("xi-api-key", key),
    None => request,
  }
}

impl Provider for ElevenLabs {
  fn forms(&self) -> &'static [Form] {
    FORMS
  }

  fn hear<'a>(
    &'a self,
    call: Call<'a>,
    sound: Vec<u8>,
    language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<String, Failed>> {
    Box::pin(async move {
      let mut parts = Parts::new()
        .text("model_id", call.model.to_owned())
        // Sounds that are no words stay out of what a person said.
        .text("tag_audio_events", "false")
        .part("file", exchange::wav(sound));

      if let Some(language) = language {
        parts = parts.text("language_code", language.to_owned());
      }

      let request = post(&call, "/v1/speech-to-text").multipart(parts);

      exchange::json::<Heard>(&call, request).await.map(|heard| heard.text)
    })
  }

  fn speak<'a>(
    &'a self,
    call: Call<'a>,
    voice: &'a str,
    text: &'a str,
    language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<Answering, Failed>> {
    Box::pin(async move {
      let mut body = json!({ "text": text, "model_id": call.model });

      if let Some(language) = language {
        body["language_code"] = language.into();
      }

      let path =
        format!("/v1/text-to-speech/{}/stream?output_format=pcm_24000", urlencoding::encode(voice));

      exchange::samples(&call, post(&call, &path).json(&body)).await
    })
  }
}
