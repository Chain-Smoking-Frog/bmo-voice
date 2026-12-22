//! Services in the shape of OpenAI's audio API: `POST /v1/audio/transcriptions` and `POST /v1/audio/speech`.

use futures_util::future::BoxFuture;
use reqwest::multipart::Form as Parts;
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde_json::json;

use super::{Call, Failed, Form, Provider, exchange};
use crate::speech::api::Answering;
use crate::wire::SpeechKind;

/// One service of the shape: its form, and the field it names the spoken language in.
#[derive(Debug)]
pub(super) struct Shaped {
  form: &'static [Form],
  language_field: &'static str,
}

pub(super) const OPENAI: Shaped = Shaped {
  form: &[Form {
    key: "openai",
    name: "OpenAI",
    offers: &[(SpeechKind::Hearing, Some("gpt-transcribe"))],
    address: Some("https://api.openai.com"),
    key_needed: true,
  }],
  language_field: "languages[]",
};

pub(super) const GROQ: Shaped = Shaped {
  form: &[Form {
    key: "groq",
    name: "Groq",
    offers: &[(SpeechKind::Hearing, Some("whisper-large-v3-turbo"))],
    address: Some("https://api.groq.com/openai"),
    key_needed: true,
  }],
  language_field: "language",
};

/// Any other service of the shape, its address and model written by whoever registers it.
pub(super) const COMPATIBLE: Shaped = Shaped {
  form: &[Form {
    key: "openai-compatible",
    name: "OpenAI-compatible",
    offers: &[(SpeechKind::Hearing, None), (SpeechKind::Speech, None)],
    address: None,
    key_needed: false,
  }],
  language_field: "language",
};

#[derive(Deserialize)]
struct Heard {
  text: String,
}

fn post(call: &Call<'_>, path: &str) -> RequestBuilder {
  let request = call.client.request(Method::POST, format!("{}{path}", call.address));

  match call.key {
    Some(key) => request.bearer_auth(key),
    None => request,
  }
}

impl Provider for Shaped {
  fn forms(&self) -> &'static [Form] {
    self.form
  }

  fn hear<'a>(
    &'a self,
    call: Call<'a>,
    sound: Vec<u8>,
    language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<String, Failed>> {
    Box::pin(async move {
      let mut parts = Parts::new().text("model", call.model.to_owned()).part("file", exchange::wav(sound));

      if let Some(language) = language {
        parts = parts.text(self.language_field, language.to_owned());
      }

      let request = post(&call, "/v1/audio/transcriptions").multipart(parts);

      exchange::json::<Heard>(&call, request).await.map(|heard| heard.text)
    })
  }

  fn speak<'a>(
    &'a self,
    call: Call<'a>,
    voice: &'a str,
    text: &'a str,
    _language: Option<&'a str>,
  ) -> BoxFuture<'a, Result<Answering, Failed>> {
    Box::pin(async move {
      let body = json!({ "model": call.model, "voice": voice, "input": text, "response_format": "pcm" });

      exchange::samples(&call, post(&call, "/v1/audio/speech").json(&body)).await
    })
  }
}
