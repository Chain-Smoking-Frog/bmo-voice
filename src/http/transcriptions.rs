//! Transcriptions: spoken files taken down in their turn.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::speaking::{caller_gone, gone};
use super::{Refused, Served, body_of};
use crate::context::Context;
use crate::events::{Events, TRANSCRIPTION_ENDED};
use crate::speech::{node, synth};
use crate::store::{self, StoreError};
use crate::wire::{NewTranscription, Transcription};

/// `POST /transcriptions`.
pub(super) async fn create_transcription(
  State(served): State<Served>,
  read: Result<Json<NewTranscription>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  if asked.files.is_empty() {
    return Err(Refused::bad_request("a transcription takes at least one file"));
  }

  // Dropped with this call, as its connection closes, which ends the transcription it asked for.
  let left = CancellationToken::new();
  let held = left.clone().drop_guard();
  let wait = asked.wait;
  let (taken, row) = oneshot::channel();
  // The row is written by the task that hears it, so a call dropped meanwhile leaves no row without one.
  let ending =
    tokio::spawn(take_down(Arc::clone(&served.context), served.events.clone(), asked, left, taken));
  let lost = |what: &str| Refused::new(StatusCode::INTERNAL_SERVER_ERROR, "failed", what.to_owned());
  let taken_in = row.await.map_err(|_| lost("the transcription was not taken in"))??;
  let answered = if wait {
    ending
      .await
      .ok()
      .flatten()
      .ok_or_else(|| lost("the transcription's end could not be read"))?
  } else {
    // The call is answered now; its end no longer ends the transcription.
    held.disarm();
    taken_in
  };

  Ok((StatusCode::CREATED, Json(answered)).into_response())
}

// One transcription taken in, told to its call, and taken down.
async fn take_down(
  context: Arc<Context>,
  events: Events,
  asked: NewTranscription,
  left: CancellationToken,
  taken: oneshot::Sender<Result<Transcription, StoreError>>,
) -> Option<Transcription> {
  let at = crate::now_ms();
  let id = match store::transcriptions::insert(&context.db, &asked.language, at).await {
    Ok(id) => id,
    Err(why) => {
      let _ = taken.send(Err(why));
      return None;
    }
  };

  // A call that waits holds its transcription by its connection, and has no caller's clock.
  if !asked.wait {
    context.transcription_reads.read(id, context.clocks.now());
  }

  // A call already gone takes no row, and its signal ends the transcription below.
  let _ = taken.send(Ok(Transcription {
    id,
    language: asked.language.clone(),
    state: "waiting".to_owned(),
    text: None,
    created_at: at,
  }));

  transcribe(&context, events, id, asked, left).await
}

// One transcription taken down in its turn, unless its call closes, the service is asked to stop or its caller's clock
// comes first, which drops its hearing where it stands; its state and the event of its end told as it comes. Answers
// it as it ended.
async fn transcribe(
  context: &Context,
  events: Events,
  id: i64,
  asked: NewTranscription,
  left: CancellationToken,
) -> Option<Transcription> {
  // Held until the end is written, so the next one does not run while this row still says `running`.
  let mut turn = None;
  let heard = tokio::select! {
    biased;
    () = left.cancelled() => Err("its caller closed the call".to_owned()),
    () = events.stopped() => Err("the service is stopping".to_owned()),
    () = caller_gone(&context.clocks, &context.transcription_reads, id), if !asked.wait => {
      Err(gone(&context.clocks))
    }
    heard = async {
      // The first await once taken in, so the turns are waited for in that order.
      turn = Some(context.transcribing.lock().await);
      hear(context, id, &asked.language, &asked.files).await
    } => heard,
  };
  let (state, text) = match heard {
    Ok(text) => ("done", Some(text)),
    Err(why) => {
      eprintln!("voice: transcription {id} failed: {why}");
      ("failed", None)
    }
  };

  let writing = events.write().await;

  if let Err(why) = store::transcriptions::set_state(&context.db, id, state, text.as_deref()).await {
    eprintln!("voice: transcription {id} was not written: {why}");
  }

  context.transcription_reads.forget(id);

  let Ok(Some(row)) = store::transcriptions::get(&context.db, id).await else {
    return None;
  };
  let ended = row.transcription();

  if let Err(why) = writing.record(TRANSCRIPTION_ENDED, &ended).await {
    eprintln!("voice: transcription {id}'s end was not published: {why}");
  }

  Some(ended)
}

/// Every transcription a stopped process left unended failed and told (docs/boundary-api.md, 「Transcriptions」): no
/// row keeps its files, so none is heard again. Answers how many there were.
pub async fn fail_left_transcriptions(context: &Context, events: &Events) -> Result<usize, StoreError> {
  let writing = events.write().await;
  let left = store::transcriptions::fail_unfinished(&context.db).await?;

  for row in &left {
    eprintln!("voice: transcription {} failed: an earlier process left it unended", row.id);
    writing.record(TRANSCRIPTION_ENDED, &row.transcription()).await?;
  }

  Ok(left.len())
}

// What was heard of a transcription whose turn has come, within the transcription's clock.
pub(super) async fn hear(
  context: &Context,
  id: i64,
  language: &str,
  files: &[String],
) -> Result<String, String> {
  let _ = store::transcriptions::set_running(&context.db, id).await;
  let clocks = &context.clocks;

  clocks
    .within(clocks.transcription, synth::transcribe(language, files, &context.settings))
    .await
    .unwrap_or_else(|| Err(format!("it was not heard within {}", node::span(clocks.transcription))))
}

/// `GET /transcriptions/{transcriptionId}`.
pub(super) async fn read_transcription(
  State(served): State<Served>,
  Path(id): Path<i64>,
) -> Result<Json<Transcription>, Refused> {
  let row = store::transcriptions::get(&served.context.db, id)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no transcription {id}")))?;

  // A read of one that has not ended starts its caller's clock again.
  if matches!(row.state.as_str(), "waiting" | "running") {
    served.context.transcription_reads.read(id, served.context.clocks.now());
  }

  Ok(Json(row.transcription()))
}
