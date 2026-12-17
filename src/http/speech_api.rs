//! The speech API, in the shape of OpenAI's (`docs/boundary-api.md`, 「The speech API」): the engine's own model
//! spoken on its own road, every other model forwarded to the speech server the settings name.

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::{Refused, Served, Took, Words, body_of, line_language, sound_path, take_in, within_bounds};
use crate::context::Context;
use crate::settings::SpeechServer;
use crate::speech::api;
use crate::speech::node::{self, NodeShell};
use crate::store::syntheses::SpokenFrom;
use crate::store::{self, voices};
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

// How the speech server is reached: through the shell of the node the settings name for it, else from this machine
// under the token kept here.
async fn road_to(
  context: &Context,
  server: &SpeechServer,
) -> Result<(Option<NodeShell>, Option<String>), Refused> {
  let Some(name) = &server.node else {
    return Ok((None, context.settings.speech_token().map_err(Refused::failed)?));
  };
  let shell = node::node_shell(&context.units, name.clone(), &context.clocks)
    .await
    .map_err(|why| Refused::failed(format!("on {name}: {why}")))?;

  Ok((Some(shell), None))
}

// A line of any other model, handed on to the speech server as it stands; the server's refusal of the request keeps
// its status.
async fn forwarded(context: &Context, asked: &NewSpeech) -> Result<Vec<u8>, Refused> {
  let Some(server) = &context.settings.speech_server else {
    return Err(Refused::new(
      StatusCode::BAD_REQUEST,
      "unknown-model",
      format!("there is no model {}; the model is {OWN_MODEL}", asked.model),
    ));
  };
  let (shell, key) = road_to(context, server).await?;

  api::speak(
    &context.clocks,
    &server.address,
    shell.as_ref(),
    key.as_deref(),
    &asked.model,
    &asked.voice,
    &asked.input,
  )
  .await
  .map_err(|refused| match refused.status {
    Some(StatusCode::BAD_REQUEST) => Refused::bad_request(refused.why),
    Some(StatusCode::NOT_FOUND) => Refused::not_found(refused.why),
    _ => Refused::failed(refused.why),
  })
}

/// `GET /v1/models`: the engine's own model, then the speech server's.
pub(super) async fn models(State(served): State<Served>) -> Result<Json<ModelList>, Refused> {
  let context = &served.context;
  let mut data = vec![Model {
    id: OWN_MODEL.to_owned(),
    object: "model".to_owned(),
    owned_by: "bmo-voice".to_owned(),
  }];

  if let Some(server) = &context.settings.speech_server {
    let (shell, key) = road_to(context, server).await?;
    let theirs = api::models(&context.clocks, &server.address, shell.as_ref(), key.as_deref())
      .await
      .map_err(Refused::failed)?;

    data.extend(theirs);
  }

  Ok(Json(ModelList {
    object: "list".to_owned(),
    data,
  }))
}
