//! The speech API, in the shape of OpenAI's (`docs/boundary-api.md`, 「The speech API」): every model forwarded to
//! the speech server on the voice node of a card the arbiter's master grants the line, its sound handed on as the
//! server makes it.

use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::syntheses::{within_bounds, within_passage};
use super::{Refused, Served, body_of};
use crate::context::Context;
use crate::speech::node::{self, NodeShell, Piece};
use crate::speech::{api, card};
use crate::store::voices;
use crate::units::arbiter::Ask;
use crate::wire::{ModelList, NewSpeech};

/// `POST /v1/audio/speech`: a line's sound, OGG/Opus or bare samples, answered as one stream from its first sound on, the stages up to
/// that sound in the `Speech-Timing` header.
pub(super) async fn speech(
  State(served): State<Served>,
  read: Result<Json<NewSpeech>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  let (format, kind) = match asked.response_format.as_deref() {
    None | Some("opus") => (api::SoundFormat::Opus, "audio/ogg"),
    Some("pcm") => (api::SoundFormat::Pcm, "audio/pcm"),
    Some(format) => {
      return Err(Refused::new(
        StatusCode::BAD_REQUEST,
        "unsupported-format",
        format!("the speech API answers opus or pcm, not {format}"),
      ));
    }
  };

  if asked.input.trim().is_empty() {
    return Err(Refused::bad_request("a speech speaks an input; this one is empty"));
  }

  within_bounds(&asked.input, Some(&asked.input))?;
  within_passage(asked.passage.as_deref())?;

  let spoken = forwarded(&served.context, &asked, format).await?;
  let mut answer = Response::new(Body::from_stream(handed_on(spoken.sound, spoken.demanded)));

  answer.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));

  if let Ok(timing) = HeaderValue::from_str(&spoken.timing.to_string()) {
    answer.headers_mut().insert(TIMING, timing);
  }

  Ok(answer)
}

pub(super) const TIMING: &str = "speech-timing";

// A line's sound handed on piece by piece. The line's card is given back as the stream ends, as it is let go of
// because its caller went, and as it fails; a sound that breaks off after its first byte fails the stream, which
// ends the caller's connection without ending its body, so no half a sound reads as a whole one.
fn handed_on(
  sound: api::Sound,
  demanded: Demanded,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> {
  futures_util::stream::unfold(Some((sound.first, sound.rest, demanded)), |state| async move {
    let (first, mut rest, demanded) = state?;

    if !first.is_empty() {
      return Some((Ok(first), Some((Vec::new(), rest, demanded))));
    }

    loop {
      match rest.recv().await {
        Some(Ok(Piece::Data(bytes))) => return Some((Ok(bytes), Some((Vec::new(), rest, demanded)))),
        Some(Ok(Piece::Timing(_))) => {}
        Some(Ok(Piece::Refused { status, said })) => {
          return Some((Err(cut(&format!("the speech server answered {status}: {said}"))), None));
        }
        Some(Err(why)) => return Some((Err(cut(&why)), None)),
        None => return None,
      }
    }
  })
}

fn cut(why: &str) -> std::io::Error {
  eprintln!("voice: a speech was cut after its first sound: {why}");

  std::io::Error::other(why.to_owned())
}

// The demand of one forwarded line, given back as this is dropped: as the line ends, and as the request's future is
// dropped because its caller went, while the card is waited for too.
pub(super) struct Demanded {
  context: Arc<Context>,
  work_key: String,
  demand: Option<i64>,
}

impl Drop for Demanded {
  fn drop(&mut self) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
      return;
    };
    let context = Arc::clone(&self.context);
    let work_key = std::mem::take(&mut self.work_key);
    let demand = self.demand;

    if demand.is_some_and(|demand| !context.cards.leave(demand)) {
      return;
    }

    runtime.spawn(async move {
      let arbiter = &context.units.arbiter;
      let ledger = context.settings.demands_folder();

      match demand {
        Some(demand) => card::give_back(arbiter, &ledger, demand).await,
        None => card::give_back_work(arbiter, &ledger, &work_key).await,
      }
    });
  }
}

// A line handed on as it stands to the speech server on the node of the card the master grants it, up to its first
// sound; the server's refusal of the request keeps its status.
struct Forwarded {
  sound: api::Sound,
  demanded: Demanded,
  timing: Value,
}

// How long the master may hold its answer to a demand for a grant, so a card free now is granted in the answer.
const GRANT_WAIT_MS: u64 = 1_000;

async fn forwarded(
  context: &Arc<Context>,
  asked: &NewSpeech,
  format: api::SoundFormat,
) -> Result<Forwarded, Refused> {
  let Some(server) = &context.settings.speech_server else {
    return Err(Refused::new(
      StatusCode::BAD_REQUEST,
      "unknown-model",
      format!("there is no model {}; no speech server is named", asked.model),
    ));
  };
  let Granted {
    demanded,
    node,
    shell,
    card_wait_ms,
  } = granted(context, format!("voice speech in {}", asked.voice)).await?;

  let called = Instant::now();
  let line = api::Line {
    model: &asked.model,
    voice: &asked.voice,
    input: &asked.input,
    passage: asked.passage.as_deref(),
  };
  let sound = api::speak_stream(&server.address, &shell, &line, format)
    .await
    .map_err(|why| refused(&node, why))?;
  let mut timing = sound
    .timing
    .as_deref()
    .and_then(|said| serde_json::from_str::<Value>(said).ok())
    .filter(Value::is_object)
    .unwrap_or_else(|| json!({}));

  timing["cardWaitMs"] = json!(card_wait_ms);
  timing["nodeMs"] = json!(called.elapsed().as_millis() as u64);
  timing["node"] = json!(node);

  Ok(Forwarded {
    sound,
    demanded,
    timing,
  })
}

/// A card of the voice's held for one call of the speech server, given back as `demanded` is dropped, with the shell
/// of its node.
pub(super) struct Granted {
  pub demanded: Demanded,
  pub node: String,
  pub shell: NodeShell,
  pub card_wait_ms: u64,
}

pub(super) async fn granted(context: &Arc<Context>, reference: String) -> Result<Granted, Refused> {
  let work_key = format!("{}{:016x}", node::WORK, rand::random::<u64>());
  let ask = Ask {
    service_name: node::SERVICE.to_owned(),
    count: 1,
    work_key: Some(work_key.clone()),
    reference: Some(reference),
    wait_ms: Some(GRANT_WAIT_MS),
  };
  let mut demanded = Demanded {
    context: Arc::clone(context),
    work_key,
    demand: None,
  };
  let ledger = context.settings.demands_folder();
  let waited = Instant::now();
  let held = card::hold_shared(&context.units.arbiter, &ledger, &context.cards, &ask, &mut |why| {
    eprintln!("voice: the {} waits for its card: {why}", ask.reference.as_deref().unwrap_or_default());
  })
  .await
  .map_err(Refused::failed)?;
  let card_wait_ms = waited.elapsed().as_millis() as u64;

  demanded.demand = Some(held.demand);

  let node = held.node;
  let shell = node::node_shell(&context.units, node.clone(), &context.clocks)
    .await
    .map_err(|why| Refused::failed(format!("on {node}: {why}")))?;

  Ok(Granted {
    demanded,
    node,
    shell,
    card_wait_ms,
  })
}

/// A call of the speech server on `node` that came to nothing, the server's refusal of the request keeping its status.
pub(super) fn refused(node: &str, why: api::Unspoken) -> Refused {
  refused_by(why.status, format!("on {node}: {}", why.why))
}

pub(super) fn refused_by(status: Option<StatusCode>, why: String) -> Refused {
  match status {
    Some(StatusCode::BAD_REQUEST) => Refused::bad_request(why),
    Some(StatusCode::NOT_FOUND) => Refused::not_found(why),
    _ => Refused::failed(why),
  }
}

// The first voice node, in the node list's order, whose own shell answers, with that shell.
async fn first_node(context: &Context) -> Result<(String, NodeShell), Refused> {
  let mut last = None;

  for name in voices::node_names(&context.db).await? {
    let answering = match node::node_shell(&context.units, name.clone(), &context.clocks).await {
      Ok(shell) => shell.answers().await.map(|()| shell),
      Err(why) => Err(why),
    };

    match answering {
      Ok(shell) => return Ok((name, shell)),
      Err(why) => last = Some(format!("on {name}: {why}")),
    }
  }

  Err(Refused::failed(last.map_or_else(
    || "no voice node is listed, so there is no speech server to ask".to_owned(),
    |why| format!("no voice node answers; {why}"),
  )))
}

/// `GET /v1/models`: the speech server's models, asked on a voice node with no card.
pub(super) async fn models(State(served): State<Served>) -> Result<Json<ModelList>, Refused> {
  let context = &served.context;
  let mut data = Vec::new();

  if let Some(server) = &context.settings.speech_server {
    let (node, shell) = first_node(context).await?;
    let theirs = api::models(&context.clocks, &server.address, &shell)
      .await
      .map_err(|why| Refused::failed(format!("on {node}: {why}")))?;

    data.extend(theirs);
  }

  Ok(Json(ModelList {
    object: "list".to_owned(),
    data,
  }))
}
