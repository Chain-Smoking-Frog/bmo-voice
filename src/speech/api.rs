//! A line spoken by a speech API in the shape of OpenAI's `POST /v1/audio/speech` (`docs/voice-plan.md`, 「Which
//! road speaks a line」): the API, the model and the voice of it a voice folder's `voice.toml` names, the call that
//! answers a line's sound and the calls that list the models and the voices of a speech server on a node.

use std::path::Path;

use futures_util::StreamExt;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::context::Clocks;
use crate::settings::{Settings, Unread};
use crate::speech::node::{self, NodeShell, Piece, Pieces};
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

/// The `[speech]` table of a voice a speech API speaks, or why there is none: its engine is another, or its folder
/// does not say.
pub fn of(voice: &VoiceRow) -> Result<Speech, String> {
  let engine = voice.engine()?;

  if engine != ENGINE {
    return Err(format!("{} is a {engine} voice, which no speech API speaks", voice.name));
  }

  let file = Path::new(&voice.checkpoint).join("voice.toml");
  let text =
    std::fs::read_to_string(&file).map_err(|why| format!("{} cannot be read: {why}", file.display()))?;

  toml::from_str::<Declared>(&text)
    .map(|declared| declared.speech)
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

/// A line as the speech API is asked it: its words, who says them, and the passage it is a sentence of, where its
/// caller names one.
pub struct Line<'a> {
  pub model: &'a str,
  pub voice: &'a str,
  pub input: &'a str,
  pub passage: Option<&'a str>,
}

impl Line<'_> {
  fn body(&self, format: SoundFormat) -> Value {
    let mut body = json!({
      "model": self.model, "voice": self.voice, "input": self.input, "response_format": format.asked()
    });

    // Left out where there is none: a speech API that knows no passage refuses the field.
    if let Some(passage) = self.passage {
      body["passage"] = json!(passage);
    }

    body
  }
}

/// A line asked of the speech API at `address`, answered as soon as its first sound is there: where the API refuses
/// it, answers Opus asked of it with no Ogg sound, or does not answer within the speech answer's clock, that is the failure, and
/// otherwise the sound comes on as it is made.
pub async fn speak(
  clocks: &Clocks,
  address: &str,
  key: Option<&str>,
  line: &Line<'_>,
  format: SoundFormat,
) -> Result<Answering, Unspoken> {
  let body = line.body(format);
  let url = format!("{}/v1/audio/speech", address.trim_end_matches('/'));
  let opened = async {
    let client = road_client(address).map_err(|why| unanswered(why.to_string()))?;
    let mut request = client.post(&url).json(&body);

    if let Some(key) = key {
      request = request.bearer_auth(key);
    }

    let answer = request.send().await.map_err(|why| silent(address, why))?;
    let status = answer.status();

    if !status.is_success() {
      let said = answer.text().await.unwrap_or_default();
      let said: String = said.trim().chars().take(MOST_SAID).collect();

      return Err(Unspoken {
        status: Some(status),
        why: format!("the speech API at {address} answered {status}: {said}"),
      });
    }

    let timing = answer
      .headers()
      .get("speech-timing")
      .and_then(|said| said.to_str().ok())
      .map(str::to_owned);
    let mut rest = answer.bytes_stream().boxed();
    let first = loop {
      match rest.next().await {
        Some(Ok(bytes)) if bytes.is_empty() => {}
        Some(Ok(bytes)) => break bytes.to_vec(),
        Some(Err(why)) => {
          return Err(unanswered(format!("the speech API at {address} broke off its answer: {why}")));
        }
        None => return Err(unanswered(format!("the speech API at {address} answered with no sound"))),
      }
    };

    if format == SoundFormat::Opus && !first.starts_with(b"OggS") {
      return Err(unanswered(format!(
        "the speech API at {address} answered {status} with no Ogg/Opus sound"
      )));
    }

    Ok(Answering {
      timing,
      first,
      rest,
      address: address.to_owned(),
    })
  };

  clocks.within(clocks.speech_answer, opened).await.unwrap_or_else(|| {
    Err(unanswered(format!(
      "the speech API at {address} did not answer within {}",
      node::span(clocks.speech_answer)
    )))
  })
}

/// A speech API's answer whose first sound is there: the server's own timing header where it sent one, the first bytes,
/// which are checked to be Ogg where Opus was asked, and the rest as it comes.
pub struct Answering {
  pub timing: Option<String>,
  pub first: Vec<u8>,
  rest: futures_util::stream::BoxStream<'static, Result<axum::body::Bytes, reqwest::Error>>,
  address: String,
}

impl Answering {
  /// The next bytes of the sound, none once it ended; a sound the API does not go on with within the speech answer's
  /// clock, or breaks off, is the failure.
  pub async fn next(&mut self, clocks: &Clocks) -> Result<Option<axum::body::Bytes>, Unspoken> {
    let address = &self.address;
    let next = clocks.within(clocks.speech_answer, self.rest.next()).await;

    match next {
      None => Err(unanswered(format!(
        "the speech API at {address} stood still for {} in its sound",
        node::span(clocks.speech_answer)
      ))),
      Some(None) => Ok(None),
      Some(Some(Ok(bytes))) => Ok(Some(bytes)),
      Some(Some(Err(why))) => {
        Err(unanswered(format!("the speech API at {address} broke off its sound: {why}")))
      }
    }
  }
}

/// A line's sound as the speech server on a node makes it: the server's own timing of the stages up to its first sound,
/// the first bytes of the stream, which are checked to be Ogg, and the rest of it as it comes.
pub struct Sound {
  pub timing: Option<String>,
  pub first: Vec<u8>,
  pub rest: Pieces,
}

/// The sound a line is asked in of the speech server on a node: OGG/Opus, or bare 16-bit mono samples at 24 kHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundFormat {
  Opus,
  Pcm,
}

impl SoundFormat {
  fn asked(self) -> &'static str {
    match self {
      Self::Opus => "opus",
      Self::Pcm => "pcm",
    }
  }
}

/// A line asked of the speech server on a node, answered as soon as its first sound is there: where the server
/// refuses it, answers Opus asked of it with no Ogg sound, or does not answer within the speech answer's clock, that is the failure, and
/// otherwise the sound comes on as it is made. The node call is ended as `rest` is let go of.
pub async fn speak_stream(
  address: &str,
  node: &NodeShell,
  line: &Line<'_>,
  format: SoundFormat,
) -> Result<Sound, Unspoken> {
  let body = line.body(format);
  let url = format!("{}/v1/audio/speech", address.trim_end_matches('/'));
  let mut rest = node::speech_stream(node, "POST", &url, Some(node::Sent::json(&body)));
  let mut timing = None;

  let first = loop {
    match rest.recv().await {
      Some(Ok(Piece::Timing(said))) => timing = Some(said),
      Some(Ok(Piece::Data(bytes))) => break bytes,
      Some(Ok(Piece::Refused { status, said })) => {
        let status = StatusCode::from_u16(status).map_err(|why| silent(address, why))?;
        let said: String = said.trim().chars().take(MOST_SAID).collect();

        return Err(Unspoken {
          status: Some(status),
          why: format!("the speech API at {address} answered {status}: {said}"),
        });
      }
      Some(Err(why)) => return Err(silent(address, why)),
      None => return Err(unanswered(format!("the speech API at {address} answered with no sound"))),
    }
  };

  if format == SoundFormat::Opus && !first.starts_with(b"OggS") {
    return Err(unanswered(format!("the speech API at {address} answered with no Ogg/Opus sound")));
  }

  Ok(Sound {
    timing,
    first,
    rest,
  })
}

#[derive(Deserialize)]
struct Listed {
  data: Vec<Model>,
}

#[derive(Deserialize)]
struct Installed {
  voices: Vec<String>,
}

/// What the speech server at `address` on a node hears in a WAV, its JSON answer as it wrote it, within the speech
/// answer's clock.
pub async fn hear(
  clocks: &Clocks,
  address: &str,
  node: &NodeShell,
  sound: Vec<u8>,
  language: Option<&str>,
) -> Result<Vec<u8>, Unspoken> {
  let query = language.map(|language| format!("?language={language}")).unwrap_or_default();
  let url = format!("{}/v1/audio/transcriptions{query}", address.trim_end_matches('/'));
  let body = node::Sent {
    kind: "audio/wav",
    bytes: sound,
  };
  let asked = async {
    let (status, body) = node::speech_on_node(node, "POST", &url, Some(body))
      .await
      .map_err(|why| silent(address, why))?;
    let status = StatusCode::from_u16(status).map_err(|why| silent(address, why))?;

    said_well(address, status, body)
  };

  clocks.within(clocks.speech_answer, asked).await.unwrap_or_else(|| {
    Err(unanswered(format!(
      "the speech API at {address} did not answer within {}",
      node::span(clocks.speech_answer)
    )))
  })
}

// A 2xx answer's body, any other status being the refusal it is.
fn said_well(address: &str, status: StatusCode, body: Vec<u8>) -> Result<Vec<u8>, Unspoken> {
  if status.is_success() {
    return Ok(body);
  }

  let said: String = String::from_utf8_lossy(&body).trim().chars().take(MOST_SAID).collect();

  Err(Unspoken {
    status: Some(status),
    why: format!("the speech API at {address} answered {status}: {said}"),
  })
}

/// The models the speech server at `address` on a node names, as its `GET /v1/models` lists them.
pub async fn models(clocks: &Clocks, address: &str, node: &NodeShell) -> Result<Vec<Model>, Unspoken> {
  list::<Listed>(clocks, address, node, "/v1/models", "models")
    .await
    .map(|listed| listed.data)
}

/// The voices installed on the speech server at `address` on a node, as its `GET /v1/voices` lists them.
pub async fn voices(clocks: &Clocks, address: &str, node: &NodeShell) -> Result<Vec<String>, Unspoken> {
  list::<Installed>(clocks, address, node, "/v1/voices", "voices")
    .await
    .map(|installed| installed.voices)
}

async fn list<T: DeserializeOwned>(
  clocks: &Clocks,
  address: &str,
  node: &NodeShell,
  path: &str,
  what: &str,
) -> Result<T, Unspoken> {
  let (status, body) = answered(clocks, address, Some(node), None, Method::GET, path, None).await?;

  serde_json::from_slice(&body).map_err(|why| {
    unanswered(format!("the speech API at {address} answered {status} with no list of {what}: {why}"))
  })
}

// The status and the body of the API's 2xx answer to one call, within the speech answer's clock.
async fn answered(
  clocks: &Clocks,
  address: &str,
  node: Option<&NodeShell>,
  key: Option<&str>,
  method: Method,
  path: &str,
  body: Option<Value>,
) -> Result<(StatusCode, Vec<u8>), Unspoken> {
  let url = format!("{}{path}", address.trim_end_matches('/'));
  let asked = async {
    let (status, body) = match node {
      Some(shell) => through_node(shell, address, &url, method, body).await?,
      None => over_http(address, &url, key, method, body).await?,
    };

    Ok((status, said_well(address, status, body)?))
  };

  clocks.within(clocks.speech_answer, asked).await.unwrap_or_else(|| {
    Err(unanswered(format!(
      "the speech API at {address} did not answer within {}",
      node::span(clocks.speech_answer)
    )))
  })
}

fn silent(address: &str, why: impl std::fmt::Display) -> Unspoken {
  unanswered(format!("the speech API at {address} did not answer: {why}"))
}

// One call from this machine, the key its bearer.
async fn over_http(
  address: &str,
  url: &str,
  key: Option<&str>,
  method: Method,
  body: Option<Value>,
) -> Result<(StatusCode, Vec<u8>), Unspoken> {
  let client = road_client(address).map_err(|why| unanswered(why.to_string()))?;
  let mut request = client.request(method, url);

  if let Some(body) = body {
    request = request.json(&body);
  }

  if let Some(key) = key {
    request = request.bearer_auth(key);
  }

  let answer = request.send().await.map_err(|why| silent(address, why))?;
  let status = answer.status();
  let body = answer
    .bytes()
    .await
    .map_err(|why| unanswered(format!("the speech API at {address} broke off its answer: {why}")))?;

  Ok((status, body.to_vec()))
}

// One call through the shell of the node the API stands on.
async fn through_node(
  shell: &NodeShell,
  address: &str,
  url: &str,
  method: Method,
  body: Option<Value>,
) -> Result<(StatusCode, Vec<u8>), Unspoken> {
  let body = body.map(|body| node::Sent::json(&body));
  let (status, body) = node::speech_on_node(shell, method.as_str(), url, body)
    .await
    .map_err(|why| silent(address, why))?;
  let status = StatusCode::from_u16(status).map_err(|why| silent(address, why))?;

  Ok((status, body))
}
