//! Deepgram: `POST /v1/listen` with the WAV as its body, the key in `Authorization: Token`.

use futures_util::future::BoxFuture;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Method, Url};
use serde::Deserialize;

use super::{BAD_ANSWER, Call, Failed, Form, Provider, UNREACHABLE, exchange};
use crate::wire::SpeechKind;

const FORMS: &[Form] = &[Form {
  key: "deepgram",
  name: "Deepgram",
  offers: &[(SpeechKind::Hearing, Some("nova-3"))],
  address: Some("https://api.deepgram.com"),
  key_needed: true,
}];

#[derive(Debug)]
pub(super) struct Deepgram;

#[derive(Deserialize)]
struct Answer {
  results: Results,
}

#[derive(Deserialize)]
struct Results {
  channels: Vec<Channel>,
}

#[derive(Deserialize)]
struct Channel {
  alternatives: Vec<Alternative>,
}

#[derive(Deserialize)]
struct Alternative {
  transcript: String,
}

impl Provider for Deepgram {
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
      let mut url = Url::parse(&format!("{}/v1/listen", call.address)).map_err(|why| Failed {
        code: UNREACHABLE,
        said: format!("the address does not read: {why}"),
      })?;
      let spoken = match language {
        Some(language) => ("language", language),
        // With neither, the sound is taken for English.
        None => ("detect_language", "true"),
      };

      url
        .query_pairs_mut()
        .append_pair("model", call.model)
        .append_pair("punctuate", "true")
        .append_pair(spoken.0, spoken.1);

      let mut request =
        call.client.request(Method::POST, url).header(CONTENT_TYPE, "audio/wav").body(sound);

      if let Some(key) = call.key {
        request = request.header(AUTHORIZATION, format!("Token {key}"));
      }

      let answer = exchange::json::<Answer>(&call, request).await?;

      answer
        .results
        .channels
        .into_iter()
        .next()
        .and_then(|channel| channel.alternatives.into_iter().next())
        .map(|alternative| alternative.transcript)
        .ok_or_else(|| Failed {
          code: BAD_ANSWER,
          said: "the answer holds no transcript".to_owned(),
        })
    })
  }
}
