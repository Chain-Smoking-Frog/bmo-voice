//! The speech API, in the shape of OpenAI's (`docs/boundary-api.md`, 「The speech API」): the engine's own model
//! spoken on its own road, every other model forwarded to the speech server on the voice node of a card the
//! arbiter's master grants the line.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::{Refused, Served, Took, Words, body_of, line_language, sound_path, take_in, within_bounds};
use crate::context::Context;
use crate::speech::node::{self, NodeShell};
use crate::speech::{api, card};
use crate::store::syntheses::SpokenFrom;
use crate::store::{self, voices};
use crate::units::arbiter::Ask;
use crate::wire::{Model, ModelList, NewSpeech, SynthesisState};

/// The model the engine speaks itself, on the card the arbiter grants: a voice of this engine is one of its voices.
const OWN_MODEL: &str = "fish-s2-pro";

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

  let sound = if asked.model == OWN_MODEL {
    spoken_here(&served, asked.voice, asked.input).await?
  } else {
    forwarded(&served.context, &asked).await?
  };

  Ok(([(header::CONTENT_TYPE, "audio/ogg")], sound).into_response())
}

// A line of the engine's own model: a synthesis of the input as it stands, waited for to its end. The wait reads it
// for its caller, so a caller that goes, dropping the wait, ends it on the caller's clock.
async fn spoken_here(served: &Served, voice: String, input: String) -> Result<Vec<u8>, Refused> {
  let context = &served.context;
  let mut own = None;

  if let Some(row) = voices::voice(&context.db, &voice).await?
    && row.engine().map_err(Refused::failed)? == OWN_MODEL
  {
    own = Some(row);
  }

  let row = own.ok_or_else(|| Refused::not_found(format!("there is no {OWN_MODEL} voice {voice}")))?;
  let words = Words {
    language: line_language(None, &input, &row)?,
    text: input.clone(),
    spoken: Some(input),
    asked_by: None,
    conversion: None,
    from: Some(SpokenFrom::Caller),
  };
  let Took::New(synthesis, mut speaking) = take_in(served, row, words, None, None).await? else {
    return Err(Refused::failed("a synthesis with no key was answered as one already held"));
  };
  let id = synthesis.id;

  loop {
    let again = context.clocks.now() + context.clocks.caller_gone / 4;

    tokio::select! {
      biased;
      _ = &mut speaking => break,
      () = context.clocks.until(again) => context.reads.read(id, context.clocks.now()),
    }
  }

  let ended = store::syntheses::get(&context.db, id)
    .await?
    .ok_or_else(|| Refused::failed(format!("synthesis {id} is gone")))?
    .synthesis();

  if ended.state != SynthesisState::Done {
    let why = ended.failure.unwrap_or_else(|| format!("synthesis {id} was not spoken"));

    return Err(Refused::failed(why));
  }

  tokio::fs::read(sound_path(context, id))
    .await
    .map_err(|why| Refused::failed(format!("synthesis {id}'s sound cannot be read: {why}")))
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

// A line of any other model, handed on as it stands to the speech server on the node of the card the master grants
// it; the server's refusal of the request keeps its status.
async fn forwarded(context: &Arc<Context>, asked: &NewSpeech) -> Result<Vec<u8>, Refused> {
  let Some(server) = &context.settings.speech_server else {
    return Err(Refused::new(
      StatusCode::BAD_REQUEST,
      "unknown-model",
      format!("there is no model {}; the model is {OWN_MODEL}", asked.model),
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

/// `GET /v1/models`: the engine's own model, then the speech server's, asked on a voice node with no card.
pub(super) async fn models(State(served): State<Served>) -> Result<Json<ModelList>, Refused> {
  let context = &served.context;
  let mut data = vec![Model {
    id: OWN_MODEL.to_owned(),
    object: "model".to_owned(),
    owned_by: "bmo-voice".to_owned(),
  }];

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
