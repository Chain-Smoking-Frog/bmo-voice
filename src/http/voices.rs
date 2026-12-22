//! The voices, their encodings and the speech servers of the voice nodes.

use std::path::PathBuf;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::{Refused, Served, body_of, page_size, query_of};
use crate::context::Context;
use crate::policy::POLICY;
use crate::speech::{api, node, synth};
use crate::store::{self, voices};
use crate::wire::{Encoding, NewEncoding, Page, PageQuery, Voice, VoiceServer};

fn voice_of(row: &voices::VoiceRow) -> Result<Voice, Refused> {
  let engine = row.engine().map_err(|why| Refused::failed(format!("voice {}: {why}", row.name)))?;

  Ok(Voice {
    name: row.name.clone(),
    language: row.language.clone(),
    checkpoint: row.checkpoint.clone(),
    served: POLICY.engines.contains(&engine),
    engine,
    emotions: POLICY.emotions.clone(),
    changed_at: row.set_at.saturating_mul(1_000),
  })
}

/// `GET /voices`.
pub(super) async fn list_voices(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<Voice>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let rows = voices::rows(&served.context.db).await?;
  let mut items: Vec<Voice> = rows
    .iter()
    .filter(|row| query.after.as_ref().is_none_or(|after| row.name > *after))
    .map(voice_of)
    .collect::<Result<_, _>>()?;
  let more = items.len() > limit;

  items.truncate(limit);

  Ok(Json(Page { items, more }))
}

/// `GET /voices/{voiceName}`.
pub(super) async fn read_voice(
  State(served): State<Served>,
  Path(voice_name): Path<String>,
) -> Result<Json<Voice>, Refused> {
  let row = voices::voice(&served.context.db, &voice_name)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no voice {voice_name}")))?;

  Ok(Json(voice_of(&row)?))
}

/// `POST /encodings`: a reference recording encoded into a sound here and now, answered once it stands.
pub(super) async fn create_encoding(
  State(served): State<Served>,
  read: Result<Json<NewEncoding>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;
  let source = PathBuf::from(&asked.from_wav);

  if !source.is_file() {
    return Err(Refused::new(
      StatusCode::UNPROCESSABLE_ENTITY,
      "unreadable-source",
      format!("there is no file at {}", asked.from_wav),
    ));
  }

  let at = crate::now_ms();
  let id = store::encodings::insert(&served.context.db, &asked.from_wav, at).await?;
  let out = served.context.settings.voice_folder().join("encodings").join(format!("{id}.ogg"));
  let _ = tokio::fs::create_dir_all(out.parent().unwrap_or(&out)).await;

  match synth::encode(&source, &out, &served.context.settings).await {
    Ok(()) => {
      store::encodings::set_state(&served.context.db, id, "done", Some(&out.to_string_lossy())).await?;
      let encoding = Encoding {
        id,
        state: "done".to_owned(),
        created_at: at,
      };

      Ok((StatusCode::CREATED, Json(encoding)).into_response())
    }
    Err(why) => {
      let _ = store::encodings::set_state(&served.context.db, id, "failed", None).await;

      Err(Refused::failed(why))
    }
  }
}

// The voices installed on a node's speech server; none where the node or its server does not answer, or the settings
// name no speech server.
async fn installed_on(context: &Context, name: String) -> Option<Vec<String>> {
  let server = context.settings.speech_server.as_ref()?;
  let shell = node::node_shell(&context.units, name, &context.clocks).await.ok()?;

  api::voices(&context.clocks, &server.address, &shell).await.ok()
}

/// `GET /voice-servers`.
pub(super) async fn list_voice_servers(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<VoiceServer>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let names = voices::node_names(&served.context.db).await?;
  // The page's nodes are chosen before any is reached, so no borrow of the query is held across a call.
  let chosen: Vec<String> = names
    .into_iter()
    .filter(|name| query.after.as_ref().is_none_or(|after| name > after))
    .take(limit + 1)
    .collect();
  let mut items = Vec::new();

  for name in chosen {
    let (state, voice_names) = match installed_on(&served.context, name.clone()).await {
      Some(mut installed) => {
        installed.sort();
        ("running", installed)
      }
      None => ("absent", Vec::new()),
    };

    items.push(VoiceServer {
      node_name: name,
      state: state.to_owned(),
      voice_names,
    });
  }

  let more = items.len() > limit;

  items.truncate(limit);

  Ok(Json(Page { items, more }))
}
