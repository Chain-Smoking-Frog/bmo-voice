//! A line spoken by a speech API in the shape of OpenAI's `POST /v1/audio/speech` (`docs/voice-plan.md`, 「Which
//! road speaks a line」): the API, the model and the voice of it a voice folder's `voice.toml` names, the call that
//! answers a line's sound and the call that lists an API's models.

use std::path::Path;

use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::context::Clocks;
use crate::settings::{Settings, Unread};
use crate::speech::{node, synth};
use crate::store::voices::VoiceRow;
use crate::units::road_client;
use crate::wire::Model;

/// The engine a voice folder names for its lines to be spoken by a speech API.
pub const ENGINE: &str = "openai-speech";

// The most characters of a refusal's body its sentence carries.
const MOST_SAID: usize = 300;

/// The `[speech]` table of a voice folder's `voice.toml`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speech {
  /// The API's base address, which `/v1/audio/speech` stands under.
  pub address: String,
  /// The model the API is asked for.
  pub model: String,
  /// The voice's name as the API knows it.
  pub voice: String,
  /// The file under the data root's `env/` holding the API's key, where it wants one.
  pub key_file: Option<String>,
}

impl Speech {
  /// The key the API is asked with, none where the voice names no file of one.
  pub fn key(&self, settings: &Settings) -> Result<Option<String>, Unread> {
    match &self.key_file {
      Some(name) => settings.token(name),
      None => Ok(None),
    }
  }
}

#[derive(Deserialize)]
struct Declared {
  speech: Speech,
}

/// The `[speech]` table of a voice a speech API speaks; none for a voice of another engine, and the reason where its
/// folder does not say.
pub fn of(voice: &VoiceRow) -> Result<Option<Speech>, String> {
  if voice.engine()? != ENGINE {
    return Ok(None);
  }

  let file = Path::new(&voice.checkpoint).join("voice.toml");
  let text =
    std::fs::read_to_string(&file).map_err(|why| format!("{} cannot be read: {why}", file.display()))?;

  toml::from_str::<Declared>(&text)
    .map(|declared| Some(declared.speech))
    .map_err(|why| format!("{} does not read: {why}", file.display()))
}

/// A call of a speech API that came to nothing: the status it refused with, none where no refusal of it stands, and
/// the sentence saying what happened.
#[derive(Debug)]
pub struct Unspoken {
  pub status: Option<StatusCode>,
  pub why: String,
}

impl std::fmt::Display for Unspoken {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.why)
  }
}

fn unanswered(why: String) -> Unspoken {
  Unspoken { status: None, why }
}

/// A line's whole sound as the speech API at `address` answers it, OGG/Opus, within the speech answer's clock.
pub async fn speak(
  clocks: &Clocks,
  address: &str,
  key: Option<&str>,
  model: &str,
  voice: &str,
  input: &str,
) -> Result<Vec<u8>, Unspoken> {
  let body = json!({ "model": model, "voice": voice, "input": input, "response_format": "opus" });
  let (status, sound) =
    answered(clocks, address, key, Method::POST, "/v1/audio/speech", Some(body)).await?;

  if synth::ogg_opus_seconds(&sound).is_none() {
    return Err(unanswered(format!(
      "the speech API at {address} answered {status} with no Ogg/Opus sound"
    )));
  }

  Ok(sound)
}

#[derive(Deserialize)]
struct Listed {
  data: Vec<Model>,
}

/// The models the speech API at `address` names, as its `GET /v1/models` lists them.
pub async fn models(clocks: &Clocks, address: &str, key: Option<&str>) -> Result<Vec<Model>, Unspoken> {
  let (status, body) = answered(clocks, address, key, Method::GET, "/v1/models", None).await?;

  serde_json::from_slice::<Listed>(&body).map(|listed| listed.data).map_err(|why| {
    unanswered(format!("the speech API at {address} answered {status} with no list of models: {why}"))
  })
}

// The status and the body of the API's 2xx answer to one call, within the speech answer's clock.
async fn answered(
  clocks: &Clocks,
  address: &str,
  key: Option<&str>,
  method: Method,
  path: &str,
  body: Option<Value>,
) -> Result<(StatusCode, Vec<u8>), Unspoken> {
  let asked = async {
    let client = road_client(address).map_err(|why| unanswered(why.to_string()))?;
    let mut request = client.request(method, format!("{}{path}", address.trim_end_matches('/')));

    if let Some(body) = body {
      request = request.json(&body);
    }

    if let Some(key) = key {
      request = request.bearer_auth(key);
    }

    let answer = request
      .send()
      .await
      .map_err(|why| unanswered(format!("the speech API at {address} did not answer: {why}")))?;
    let status = answer.status();
    let body = answer
      .bytes()
      .await
      .map_err(|why| unanswered(format!("the speech API at {address} broke off its answer: {why}")))?;

    if !status.is_success() {
      let said: String = String::from_utf8_lossy(&body).trim().chars().take(MOST_SAID).collect();

      return Err(Unspoken {
        status: Some(status),
        why: format!("the speech API at {address} answered {status}: {said}"),
      });
    }

    Ok((status, body.to_vec()))
  };

  clocks.within(clocks.speech_answer, asked).await.unwrap_or_else(|| {
    Err(unanswered(format!(
      "the speech API at {address} did not answer within {}",
      node::span(clocks.speech_answer)
    )))
  })
}
