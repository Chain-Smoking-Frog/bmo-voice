//! One exchange with a registered service, whichever its provider: sent within the service's answer clock, its
//! refusal told by its code, and its answer read as the words or the sound it is to be.

use std::error::Error;

use futures_util::StreamExt;
use reqwest::multipart::Part;
use reqwest::{RequestBuilder, Response, StatusCode, Url};
use serde::de::DeserializeOwned;

use super::{BAD_ANSWER, Call, Failed, KEY_REFUSED, OVER_LIMIT, REFUSED, SLOW, UNREACHABLE};
use crate::speech::api::{self, Answering, NotBegun, Stopped};
use crate::speech::node;

/// The most characters of a service's own words a failure carries.
const MOST_SAID: usize = 300;
/// The most bytes read of an answer that is not sound.
const MOST_BODY: usize = 1024 * 1024;

impl Failed {
  // What was said, the key and the address taken out of it before it is cut to length.
  fn told(call: &Call<'_>, code: &'static str, said: &str) -> Self {
    let host = Url::parse(call.address).ok().and_then(|url| url.host_str().map(str::to_owned));
    let hidden = [(call.key, "[key]"), (Some(call.address), "[address]"), (host.as_deref(), "[address]")];
    let said = hidden.into_iter().fold(said.to_owned(), |said, (value, mark)| {
      match value.filter(|value| !value.is_empty()) {
        Some(value) => said.replace(value, mark),
        None => said,
      }
    });

    Self {
      code,
      said: said.trim().chars().take(MOST_SAID).collect(),
    }
  }
}

// An error and what caused it, without the URL it was met at.
fn chain(why: reqwest::Error) -> String {
  let why = why.without_url();
  let mut said = why.to_string();
  let mut cause = why.source();

  while let Some(error) = cause {
    said.push_str(&format!(": {error}"));
    cause = error.source();
  }

  said
}

// A body read whole, none past the bound.
async fn body(call: &Call<'_>, answer: Response) -> Result<Vec<u8>, Failed> {
  let mut pieces = answer.bytes_stream();
  let mut read = Vec::new();

  while let Some(piece) = pieces.next().await {
    let piece = piece.map_err(|why| Failed::told(call, UNREACHABLE, &chain(why)))?;

    if read.len() + piece.len() > MOST_BODY {
      return Err(Failed::told(call, BAD_ANSWER, "the answer is too long"));
    }

    read.extend_from_slice(&piece);
  }

  Ok(read)
}

/// A WAV as the file part of a multipart body.
pub(super) fn wav(sound: Vec<u8>) -> Part {
  Part::bytes(sound)
    .file_name("speech.wav")
    .mime_str("audio/wav")
    .expect("a WAV's type is a media type")
}

// The answer where it is a success.
async fn sent(call: &Call<'_>, request: RequestBuilder) -> Result<Response, Failed> {
  let answer = request.send().await.map_err(|why| Failed::told(call, UNREACHABLE, &chain(why)))?;
  let status = answer.status();

  if status.is_success() {
    return Ok(answer);
  }

  let code = match status {
    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => KEY_REFUSED,
    StatusCode::TOO_MANY_REQUESTS => OVER_LIMIT,
    _ => REFUSED,
  };
  let said = body(call, answer).await.unwrap_or_default();

  Err(Failed::told(call, code, &format!("{status}: {}", String::from_utf8_lossy(&said))))
}

async fn within<T>(call: &Call<'_>, work: impl Future<Output = Result<T, Failed>>) -> Result<T, Failed> {
  let span = call.clocks.speech_answer;

  call
    .clocks
    .within(span, work)
    .await
    .unwrap_or_else(|| Err(Failed::told(call, SLOW, &format!("no answer within {}", node::span(span)))))
}

/// A request's JSON answer, read as `T`.
pub(super) async fn json<T: DeserializeOwned>(
  call: &Call<'_>,
  request: RequestBuilder,
) -> Result<T, Failed> {
  within(call, async {
    let answer = sent(call, request).await?;
    let read = body(call, answer).await?;

    serde_json::from_slice(&read)
      .map_err(|why| Failed::told(call, BAD_ANSWER, &format!("the answer does not read: {why}")))
  })
  .await
}

// Whether the first bytes are a JSON body or a WAV file where bare samples were asked.
fn not_samples(first: &[u8]) -> bool {
  [&b"{\""[..], b"{\n", b"{ ", b"RIFF"].iter().any(|start| first.starts_with(start))
}

/// A request's answer of bare samples, held once its first sound is there.
pub(super) async fn samples(call: &Call<'_>, request: RequestBuilder) -> Result<Answering, Failed> {
  within(call, async {
    let answer = sent(call, request).await?;
    let answering = api::begun(call.address, answer).await.map_err(|why| match why {
      NotBegun::BrokeOff(why) => Failed::told(call, UNREACHABLE, &chain(why)),
      NotBegun::NoSound => Failed::told(call, BAD_ANSWER, "the answer held no sound"),
    })?;

    if not_samples(&answering.first) {
      return Err(Failed::told(call, BAD_ANSWER, "the answer is not bare samples"));
    }

    Ok(answering)
  })
  .await
}

/// The whole of a sound begun, at most `most` bytes of it.
pub(super) async fn whole(
  call: &Call<'_>,
  mut answering: Answering,
  most: usize,
) -> Result<Vec<u8>, Failed> {
  let mut sound = std::mem::take(&mut answering.first);

  loop {
    if sound.len() > most {
      return Err(Failed::told(call, BAD_ANSWER, "the answer is too long"));
    }

    let piece = answering.piece(call.clocks).await.map_err(|why| match why {
      Stopped::StoodStill => Failed::told(
        call,
        SLOW,
        &format!("the sound stood still for {}", node::span(call.clocks.speech_answer)),
      ),
      Stopped::BrokeOff(why) => Failed::told(call, UNREACHABLE, &chain(why)),
    })?;

    match piece {
      Some(bytes) => sound.extend_from_slice(&bytes),
      None => return Ok(sound),
    }
  }
}
