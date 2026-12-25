//! The routes the voice answers (`docs/boundary-api.md`), their failures, and the router they stand on.
//! Everything a route takes and answers is [`crate::wire`]'s.

use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::de::DeserializeOwned;

use crate::callers;
use crate::context::Context;
use crate::events::Events;
use crate::speech::spoken::NotConverted;
use crate::store::StoreError;
use crate::wire::{Health, Page, WireError};

mod briefings;
mod events;
mod hearing_streams;
mod live_speech;
mod screen;
mod speaking;
mod speech_api;
mod speech_services;
mod syntheses;
mod transcriptions;
mod voiceprints;
mod voices;
mod words;

pub use briefings::take_up;
pub use events::event_start;
pub use transcriptions::fail_left_transcriptions;

/// The most a WAV to be heard holds, the speech server's own bound.
const MOST_SOUND: usize = 10 * 1024 * 1024;

/// The page size of a list where none is asked.
const PAGE: usize = 100;

/// The most a list's page holds.
const MOST_PAGE: usize = 1_000;

/// What every route stands on: the voice's context, its event log, and the service's token.
#[derive(Clone)]
pub struct Served {
  pub context: Arc<Context>,
  pub events: Events,
  pub token: Option<Arc<String>>,
}

/// A refusal: its status, its code and its English sentence (`docs/boundary-api.md`, 「Codes」).
#[derive(Debug)]
pub struct Refused {
  pub status: StatusCode,
  pub code: &'static str,
  pub error: String,
}

impl Refused {
  pub fn new(status: StatusCode, code: &'static str, error: impl Into<String>) -> Self {
    Self {
      status,
      code,
      error: error.into(),
    }
  }

  /// 400 `bad-request`: the body, the query or the path is not the shape the route takes.
  pub fn bad_request(error: impl Into<String>) -> Self {
    Self::new(StatusCode::BAD_REQUEST, "bad-request", error)
  }

  /// 404 `not-found`: nothing stands at the key the request names.
  pub fn not_found(error: impl Into<String>) -> Self {
    Self::new(StatusCode::NOT_FOUND, "not-found", error)
  }

  /// 500 `failed`: a failure the route did not expect.
  pub fn failed(error: impl std::fmt::Display) -> Self {
    Self::new(StatusCode::INTERNAL_SERVER_ERROR, "failed", error.to_string())
  }
}

impl From<StoreError> for Refused {
  fn from(why: StoreError) -> Self {
    Self::failed(why)
  }
}

impl From<NotConverted> for Refused {
  fn from(why: NotConverted) -> Self {
    match why {
      NotConverted::Table(why) => Self::failed(why),
      NotConverted::Unfilled(why) => Self::failed(why),
    }
  }
}

impl IntoResponse for Refused {
  fn into_response(self) -> Response {
    let body = WireError {
      code: self.code.to_owned(),
      error: self.error,
    };

    (self.status, Json(body)).into_response()
  }
}

// Every route, the health among them, wants the settings' token as its bearer, or a unit's key holding what the
// route asks (`crate::callers`); a call with no bearer is let in by nothing, and an empty token is no bearer.
async fn authorised(State(served): State<Served>, mut request: Request, next: Next) -> Response {
  let presented = request
    .headers()
    .get(header::AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .filter(|presented| !presented.is_empty())
    .map(str::to_owned);
  let Some(presented) = presented else {
    return Refused::new(StatusCode::UNAUTHORIZED, "unauthorized", "a missing bearer").into_response();
  };

  // A screen is held to its routes whatever bearer the console relayed it under.
  match screen::screen(request.method(), request.uri().path(), request.headers()) {
    Ok(Some(screen)) => {
      request.extensions_mut().insert(screen);
    }
    Ok(None) => {}
    Err(refused) => return refused.into_response(),
  }

  if served.token.as_deref() == Some(&presented) {
    return next.run(request).await;
  }

  let (method, path) = (request.method().clone(), request.uri().path().to_owned());
  let headers = request.headers().clone();

  match callers::admit(&served.context.units.web, &presented, &method, &path, &headers).await {
    Ok(()) => next.run(request).await,
    Err(refused) => refused.into_response(),
  }
}

async fn no_route(request: Request) -> Response {
  Refused::new(
    StatusCode::NOT_FOUND,
    "no-route",
    format!("no route answers {} {}", request.method(), request.uri().path()),
  )
  .into_response()
}

/// The service's routes.
pub fn router(served: Served) -> Router {
  Router::new()
    .route("/health", get(health))
    .route("/events", get(events::events))
    .route("/voices", get(voices::list_voices))
    .route("/voices/{voiceName}", get(voices::read_voice))
    .route("/syntheses", post(syntheses::create_synthesis))
    .route("/syntheses/{synthesisId}", get(syntheses::read_synthesis))
    .route("/syntheses/{synthesisId}/sound", get(syntheses::synthesis_sound))
    .route("/briefings", post(briefings::create_briefing).get(briefings::list_briefings))
    .route("/briefings/stop", post(briefings::stop_briefings))
    .route("/briefings/{briefingId}", get(briefings::read_briefing))
    .route("/briefings/{briefingId}/line", post(briefings::name_line))
    .route("/briefings/{briefingId}/sound", get(briefings::briefing_sound))
    .route("/transcriptions", post(transcriptions::create_transcription))
    .route("/transcriptions/{transcriptionId}", get(transcriptions::read_transcription))
    .route("/encodings", post(voices::create_encoding))
    .route("/script-readings", post(words::create_script_reading))
    .route("/spoken-conversions", post(words::create_spoken_conversion))
    .route("/voice-names", get(words::list_voice_names))
    .route("/voice-names/{written}", put(words::set_voice_name).delete(words::remove_voice_name))
    .route("/hearing-corrections", get(words::list_hearing_corrections))
    .route(
      "/hearing-corrections/{heard}",
      put(words::set_hearing_correction).delete(words::remove_hearing_correction),
    )
    .route("/voice-servers", get(voices::list_voice_servers))
    .route("/hearings", post(live_speech::hearings).layer(DefaultBodyLimit::max(MOST_SOUND)))
    .route("/hearing-streams", get(hearing_streams::hearing_streams))
    .route("/speech-streams", post(live_speech::speech_streams))
    .route("/voiceprints/{key}", get(voiceprints::read).delete(voiceprints::delete))
    .route("/voiceprints/{key}/learnings", post(voiceprints::learn))
    .route("/speech-providers", get(speech_services::providers))
    .route("/speech-services", get(speech_services::list).post(speech_services::add))
    .route(
      "/speech-services/tests",
      // A hearing's WAV comes in base64 inside the JSON.
      post(speech_services::test).layer(DefaultBodyLimit::max(MOST_SOUND.div_ceil(3) * 4 + 64 * 1024)),
    )
    .route(
      "/speech-services/{serviceId}",
      patch(speech_services::change).delete(speech_services::remove),
    )
    .route("/accounts/{account}", delete(speech_services::remove_account))
    .route("/accounts/{account}/removal", get(speech_services::account_holds))
    .route("/org-units/{unit}", delete(speech_services::remove_unit))
    .route("/org-units/{unit}/removal", get(speech_services::unit_holds))
    .route("/v1/audio/speech", post(speech_api::speech))
    .route("/v1/models", get(speech_api::models))
    .fallback(no_route)
    .layer(middleware::from_fn_with_state(served.clone(), authorised))
    .with_state(served)
}

/// `GET /health`.
async fn health() -> Json<Health> {
  Json(Health {
    ready: true,
    reason: None,
    version: crate::VERSION.to_owned(),
  })
}

fn body_of<T: DeserializeOwned>(read: Result<Json<T>, JsonRejection>) -> Result<T, Refused> {
  read
    .map(|Json(body)| body)
    .map_err(|why| Refused::bad_request(format!("the body is not the shape this route takes: {why}")))
}

fn query_of<T: DeserializeOwned>(read: Result<Query<T>, QueryRejection>) -> Result<T, Refused> {
  read
    .map(|Query(query)| query)
    .map_err(|why| Refused::bad_request(format!("the query is not the shape this route takes: {why}")))
}

fn page_size(limit: Option<u32>) -> Result<usize, Refused> {
  match limit {
    None => Ok(PAGE),
    Some(limit) if (1..=MOST_PAGE as u32).contains(&limit) => Ok(limit as usize),
    Some(limit) => Err(Refused::bad_request(format!("limit {limit} is not 1 to {MOST_PAGE}"))),
  }
}

// A page of at most `limit` items, out of a list read one past it to say whether there are more.
fn page<T>(mut items: Vec<T>, limit: usize) -> Page<T> {
  let more = items.len() > limit;

  items.truncate(limit);

  Page { items, more }
}
