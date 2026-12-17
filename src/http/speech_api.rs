//! The speech API, in the shape of OpenAI's (`docs/boundary-api.md`, 「The speech API」): every model forwarded to
//! the speech server on the voice node of a card the arbiter's master grants the line.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::{Refused, Served, body_of, within_bounds};
use crate::context::Context;
use crate::speech::node::{self, NodeShell};
use crate::speech::{api, card};
use crate::store::voices;
use crate::units::arbiter::Ask;
use crate::wire::{ModelList, NewSpeech};

/// `POST /v1/audio/speech`: a line's whole sound, OGG/Opus, answered once it is spoken.
pub(super) async fn speech(
  State(served): State<Served>,
  read: Result<Json<NewSpeech>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  if let Some(format) = asked.response_format.as_deref().filter(|format| *format != "opus") {
    return Err(Refused::new(
      StatusCode::BAD_REQUEST,
      "unsupported-format",
      format!("the speech API answers opus alone, not {format}"),
    ));
  }

  if asked.input.trim().is_empty() {
    return Err(Refused::bad_request("a speech speaks an input; this one is empty"));
  }

  within_bounds(&asked.input, Some(&asked.input))?;

  let sound = forwarded(&served.context, &asked).await?;

  Ok(([(header::CONTENT_TYPE, "audio/ogg")], sound).into_response())
}

// The demand of one forwarded line, given back as this is dropped: as the line ends, and as the request's future is
// dropped because its caller went, while the card is waited for too.
struct Demanded {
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

// A line handed on as it stands to the speech server on the node of the card the master grants it; the server's
// refusal of the request keeps its status.
async fn forwarded(context: &Arc<Context>, asked: &NewSpeech) -> Result<Vec<u8>, Refused> {
  let Some(server) = &context.settings.speech_server else {
    return Err(Refused::new(
      StatusCode::BAD_REQUEST,
      "unknown-model",
      format!("there is no model {}; no speech server is named", asked.model),
    ));
  };
  let work_key = format!("{}{:016x}", node::SPEECH_WORK, rand::random::<u64>());
  let ask = Ask {
    service_name: node::SERVICE.to_owned(),
    count: 1,
    work_key: Some(work_key.clone()),
    reference: Some(format!("voice speech in {}", asked.voice)),
  };
  let mut demanded = Demanded {
    context: Arc::clone(context),
    work_key,
    demand: None,
  };
  let ledger = context.settings.demands_folder();
  let held = card::hold(&context.units.arbiter, &ledger, &ask, &mut |why| {
    eprintln!("voice: the speech in {} waits for its card: {why}", asked.voice);
  })
  .await
  .map_err(Refused::failed)?;

  demanded.demand = Some(held.demand);

  let node = held.node;
  let shell = node::node_shell(&context.units, node.clone(), &context.clocks)
    .await
    .map_err(|why| Refused::failed(format!("on {node}: {why}")))?;

  api::speak(
    &context.clocks,
    &server.address,
    Some(&shell),
    None,
    &asked.model,
    &asked.voice,
    &asked.input,
  )
  .await
  .map_err(|refused| {
    let why = format!("on {node}: {}", refused.why);

    match refused.status {
      Some(StatusCode::BAD_REQUEST) => Refused::bad_request(why),
      Some(StatusCode::NOT_FOUND) => Refused::not_found(why),
      _ => Refused::failed(why),
    }
  })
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
