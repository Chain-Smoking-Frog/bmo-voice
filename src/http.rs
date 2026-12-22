//! The routes the voice answers (`docs/boundary-api.md`), their failures, and the router they stand on.
//! Everything a route takes and answers is [`crate::wire`]'s.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as Sent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::stream::{self, StreamExt};
use serde::de::DeserializeOwned;
use tokio::sync::{broadcast, oneshot};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::callers;
use crate::context::{Clocks, Context, Reads, Wait};
use crate::events::{
  BRIEFING_CHANGED, BRIEFING_CREATED, BRIEFING_ENDED, BRIEFING_SOUNDING, BRIEFINGS_STOPPED, Events,
  SYNTHESIS_CREATED, SYNTHESIS_ENDED, SYNTHESIS_SOUNDING, TRANSCRIPTION_ENDED, Writing,
};
use crate::policy::POLICY;
use crate::script::convert::Converted;
use crate::script::reading::Language;
use crate::script::{spoken, unconverted};
use crate::speech::growing::Sounding;
use crate::speech::{api, node, synth};
use crate::store::syntheses::{Record, SpokenFrom};
use crate::store::{self, StoreError, hearing_corrections, voices};
use crate::wire::{
  Briefing, BriefingLine, BriefingQuery, BriefingStop, BriefingsStopped, Encoding, Event, EventQuery,
  Health, HearingCorrection, NewBriefing, NewEncoding, NewHearingCorrection, NewScriptReading,
  NewSpokenConversion, NewSynthesis, NewTranscription, NewVoiceName, Page, PageQuery, ScriptReading,
  SoundTimings, SpokenConversion, Synthesis, SynthesisState, Transcription, Voice, VoiceName, VoiceServer,
  WireError,
};

mod live_speech;
mod speech_api;
mod voiceprints;

/// The most a WAV to be heard holds, the speech server's own bound.
const MOST_SOUND: usize = 10 * 1024 * 1024;
/// The most a WAV whose turn end is judged holds: half a minute of 16 kHz mono sound.
const MOST_TURN_SOUND: usize = 1024 * 1024;

/// How often an idle event stream says it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// The page size of a list where none is asked.
const PAGE: usize = 100;
/// The most a list's page holds.
const MOST_PAGE: usize = 1_000;

/// The most characters either side of a hearing correction holds.
const MOST_CORRECTION: usize = 64;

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
async fn authorised(State(served): State<Served>, request: Request, next: Next) -> Response {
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
    .route("/events", get(events))
    .route("/voices", get(list_voices))
    .route("/voices/{voiceName}", get(read_voice))
    .route("/syntheses", post(create_synthesis))
    .route("/syntheses/{synthesisId}", get(read_synthesis))
    .route("/syntheses/{synthesisId}/sound", get(synthesis_sound))
    .route("/briefings", post(create_briefing).get(list_briefings))
    .route("/briefings/stop", post(stop_briefings))
    .route("/briefings/{briefingId}", get(read_briefing))
    .route("/briefings/{briefingId}/line", post(name_line))
    .route("/briefings/{briefingId}/sound", get(briefing_sound))
    .route("/transcriptions", post(create_transcription))
    .route("/transcriptions/{transcriptionId}", get(read_transcription))
    .route("/encodings", post(create_encoding))
    .route("/script-readings", post(create_script_reading))
    .route("/spoken-conversions", post(create_spoken_conversion))
    .route("/voice-names", get(list_voice_names))
    .route("/voice-names/{written}", put(set_voice_name).delete(remove_voice_name))
    .route("/hearing-corrections", get(list_hearing_corrections))
    .route(
      "/hearing-corrections/{heard}",
      put(set_hearing_correction).delete(remove_hearing_correction),
    )
    .route("/voice-servers", get(list_voice_servers))
    .route("/hearings", post(live_speech::hearings).layer(DefaultBodyLimit::max(MOST_SOUND)))
    .route("/turn-ends", post(live_speech::turn_ends).layer(DefaultBodyLimit::max(MOST_TURN_SOUND)))
    .route("/speech-streams", post(live_speech::speech_streams))
    .route("/voiceprints/{key}", get(voiceprints::read).delete(voiceprints::delete))
    .route("/voiceprints/{key}/learnings", post(voiceprints::learn))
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

// The kinds a reader narrowed the stream to.
fn narrowing(query: &EventQuery) -> Vec<String> {
  query
    .kinds
    .iter()
    .flat_map(|kinds| kinds.split(','))
    .map(str::trim)
    .filter(|kind| !kind.is_empty())
    .map(str::to_owned)
    .collect()
}

fn wanted(kinds: &[String], event: &Event) -> bool {
  kinds.is_empty() || kinds.contains(&event.kind)
}

/// `GET /events`: the stream, or a page of it to a reader asking for JSON.
/// Where a reader of the events starts: at the cursor it named, else where none is needed — a page at the
/// oldest event kept, a stream at the newest, so the stream carries the live events only. `first` and `last`
/// are the oldest and newest event numbers kept, none where none is kept.
pub fn event_start(named: Option<i64>, page: bool, first: Option<i64>, last: Option<i64>) -> i64 {
  match named {
    Some(after) => after,
    None if page => first.map_or(0, |first| first - 1),
    None => last.unwrap_or(0),
  }
}

async fn events(
  State(served): State<Served>,
  read: Result<Query<EventQuery>, QueryRejection>,
  request: Request,
) -> Result<Response, Refused> {
  let query = query_of(read)?;
  let resumed = request
    .headers()
    .get("last-event-id")
    .and_then(|value| value.to_str().ok())
    .and_then(|id| id.trim().parse::<i64>().ok());
  let named = query.after.or(resumed);
  let kinds = narrowing(&query);
  let wants_json = request
    .headers()
    .get(header::ACCEPT)
    .and_then(|value| value.to_str().ok())
    .is_some_and(|accept| accept.contains("application/json"));
  let first = served.events.first().await?;
  let last = served.events.last().await?;
  let after = event_start(named, wants_json, first, last);

  if let (Some(after), Some(first)) = (named, first)
    && after < first - 1
  {
    return Err(Refused::new(
      StatusCode::GONE,
      "gone",
      format!("the events after {after} are no longer kept; read the collections again"),
    ));
  }

  if wants_json {
    let limit = page_size(query.limit)?;
    let mut items = served.events.since(after, Some(&kinds), Some(limit)).await?;
    let more = items.len() > limit;

    items.truncate(limit);

    return Ok(Json(Page { items, more }).into_response());
  }

  // The live channel is heard before the window is read, so nothing published between the two is lost.
  let live = served.events.listen();
  let kept = served.events.since(after, Some(&kinds), None).await?;
  let replayed = kept.last().map_or(after, |event| event.id);
  let kinds = Arc::new(kinds);
  let events = served.events.clone();
  let live = stream::unfold(live, move |mut live| {
    let kinds = Arc::clone(&kinds);
    let events = events.clone();

    async move {
      loop {
        let heard = tokio::select! {
          heard = live.recv() => heard,
          () = events.stopped() => return None,
        };

        match heard {
          Ok(event) if event.id > replayed && wanted(kinds.as_ref(), &event) => {
            return Some((event, live));
          }
          Ok(_) => continue,
          Err(broadcast::error::RecvError::Lagged(_)) => continue,
          Err(broadcast::error::RecvError::Closed) => return None,
        }
      }
    }
  });
  let sent = stream::iter(kept).chain(live).map(|event| {
    let data = serde_json::to_string(&event).unwrap_or_default();

    Ok::<_, Infallible>(Sent::default().id(event.id.to_string()).event(event.kind).data(data))
  });
  let mut response = Sse::new(sent).keep_alive(KeepAlive::new().interval(KEEP_ALIVE)).into_response();

  response
    .headers_mut()
    .insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-cache"));

  Ok(response)
}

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
async fn list_voices(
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
async fn read_voice(
  State(served): State<Served>,
  Path(voice_name): Path<String>,
) -> Result<Json<Voice>, Refused> {
  let row = voices::voice(&served.context.db, &voice_name)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no voice {voice_name}")))?;

  Ok(Json(voice_of(&row)?))
}

/// `POST /syntheses`.
async fn create_synthesis(
  State(served): State<Served>,
  read: Result<Json<NewSynthesis>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  if asked.text.trim().is_empty() {
    return Err(Refused::bad_request("a synthesis speaks a text; this one is empty"));
  }

  within_bounds(&asked.text, asked.spoken.as_deref())?;

  let key = checked_key(asked.key.as_deref())?;

  if let Some(key) = key
    && let Some(held) = store::syntheses::keyed(&served.context.db, key).await?
  {
    return Ok((StatusCode::OK, Json(read_by_caller(&served.context, &held))).into_response());
  }

  let row = voices::voice(&served.context.db, &asked.voice_name)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no voice {}", asked.voice_name)))?;

  served_voice(&row)?;
  known_emotion(asked.emotion.as_deref())?;

  let language = line_language(asked.language.as_deref(), &asked.text, &row)?;
  let words =
    words_of(&served.context, asked.text, asked.spoken.as_deref(), language, asked.asked_by.clone())
      .await?;

  match take_in(&served, row, words, asked.emotion, key).await? {
    Took::New(synthesis) => {
      Ok((StatusCode::CREATED, Json(waited(&served.context, *synthesis))).into_response())
    }
    Took::Held(held) => Ok((StatusCode::OK, Json(read_by_caller(&served.context, &held))).into_response()),
  }
}

// What taking a plain synthesis in came to: a new one, or the one another call took in under its key.
enum Took {
  New(Box<Synthesis>),
  Held(Box<store::syntheses::Row>),
}

// A plain synthesis's row written, told as created and set speaking apart, held by its caller's reads from now.
async fn take_in(
  served: &Served,
  voice: voices::VoiceRow,
  words: Words,
  emotion: Option<String>,
  key: Option<&str>,
) -> Result<Took, Refused> {
  let at = crate::now_ms();
  // Held from the row's insert to its event, so no change told of it is numbered before its creation.
  let writing = served.events.write().await;
  let taken = store::syntheses::Asked {
    voice_name: &voice.name,
    text: &words.text,
    spoken: words.spoken.as_deref(),
    language: words.language.code(),
    emotion: emotion.as_deref(),
    key,
    asked_by: words.asked_by.as_deref(),
    at,
  };
  let id = match store::syntheses::insert(&served.context.db, &taken).await? {
    store::syntheses::Taken::New(id) => id,
    // Another call with this key took its synthesis in in the moment between: that one is the answer.
    store::syntheses::Taken::Held(held) => return Ok(Took::Held(held)),
  };
  let synthesis = Synthesis {
    id,
    voice_name: voice.name.clone(),
    text: words.text.clone(),
    spoken: words.spoken.clone(),
    emotion: emotion.clone(),
    key: key.map(str::to_owned),
    asked_by: words.asked_by.clone(),
    state: SynthesisState::Waiting,
    wait: None,
    waiting_on: None,
    failure: None,
    duration_ms: None,
    sound_at: None,
    timings: None,
    created_at: at,
  };

  writing.record(SYNTHESIS_CREATED, &synthesis).await?;
  drop(writing);

  served.context.reads.read(id, served.context.clocks.now());
  eprintln!(
    "voice: synthesis {id} taken in, in {} ({}){}",
    voice.name,
    words.language.code(),
    origin(words.from)
  );

  if let Some(conversion) = &words.conversion {
    keep_record(&served.context, id, &record(conversion, words.found.clone(), words.from)).await;
  }

  speak_apart(Arc::clone(&served.context), served.events.clone(), id, None, voice, words);

  Ok(Took::New(Box::new(synthesis)))
}

// The longest key a caller may name a line by.
const MOST_KEY: usize = 200;

// A caller's key for its line, held to its shape before anything is looked up or taken in: not blank, and at most
// `MOST_KEY` characters (docs/boundary-api.md, 「Syntheses」).
fn checked_key(key: Option<&str>) -> Result<Option<&str>, Refused> {
  match key {
    Some(key) if key.trim().is_empty() || key.chars().count() > MOST_KEY => {
      Err(Refused::bad_request(format!("a key is not blank and is at most {MOST_KEY} characters")))
    }
    other => Ok(other),
  }
}

// The most characters of written words a line is taken in with.
const MOST_TEXT: usize = 10_000;
// How long the name of a passage may be.
const MOST_PASSAGE: usize = 64;

// A line's written words and the spoken words a caller gave, held to the bounds every line taken in is spoken within
// whatever its length (docs/boundary-api.md, 「Syntheses」).
fn within_bounds(text: &str, spoken: Option<&str>) -> Result<(), Refused> {
  if text.chars().count() > MOST_TEXT {
    return Err(Refused::bad_request(format!("a text is at most {MOST_TEXT} characters")));
  }

  let most_spoken = crate::speech::spoken::MOST_SPOKEN;

  if spoken.is_some_and(|words| words.chars().count() > most_spoken) {
    return Err(Refused::bad_request(format!("spoken words are at most {most_spoken} characters")));
  }

  Ok(())
}

fn within_passage(passage: Option<&str>) -> Result<(), Refused> {
  if passage.is_some_and(|name| !(1..=MOST_PASSAGE).contains(&name.chars().count())) {
    return Err(Refused::bad_request(format!("a passage is 1 to {MOST_PASSAGE} characters")));
  }

  Ok(())
}

// The briefing whose synthesis holds a key, answered 200; a key a synthesis that speaks no briefing holds is a
// conflict. A briefing's row is written right after its synthesis's, so one another call is taking in this moment is
// looked for a little while before the key is said to be a plain synthesis's.
async fn held_briefing(served: &Served, held: &store::syntheses::Row) -> Result<Response, Refused> {
  for _ in 0..20 {
    if let Some(id) = store::briefings::of_synthesis(&served.context.db, held.id).await? {
      return Ok((StatusCode::OK, Json(briefing_of(&served.context.db, id).await?)).into_response());
    }

    tokio::time::sleep(Duration::from_millis(50)).await;
  }

  Err(Refused::new(
    StatusCode::CONFLICT,
    "conflict",
    format!("the key is held by synthesis {}, which speaks no briefing", held.id),
  ))
}

// The language a line is said in (docs/boundary-api.md, 「The spoken words」): the one it names, else the one its
// written words are in, else its voice's; a voice of a language the spoken words have no check for says only lines
// that name one or whose words say one.
fn line_language(named: Option<&str>, written: &str, row: &voices::VoiceRow) -> Result<Language, Refused> {
  if let Some(named) = named {
    return Language::parse(named)
      .ok_or_else(|| Refused::bad_request(format!("there is no language {named}")));
  }

  if let Some(said) = Language::of_line(written) {
    return Ok(said);
  }

  Language::parse(&row.language).ok_or_else(|| {
    Refused::failed(format!(
      "{} speaks {}, a language the spoken words have no check for",
      row.name, row.language
    ))
  })
}

// The spoken words a caller gave, held before anything is taken in to the same check the converted words stand to,
// against the line as the mechanical conversion gave it (docs/boundary-api.md, 「The spoken words」): no caller speaks
// a word the owner's row or the figure rules settle otherwise than they settle it. Never mended: refused naming the
// first word that failed, and naming the caller's own word wherever its own written words are what failed.
fn checked_spoken(
  written: &str,
  conversion: Option<&Converted>,
  given: &str,
  language: Language,
) -> Result<String, Refused> {
  let basis = conversion.map_or(written, |held| held.line.as_str());
  let failed = match unconverted::found(basis, given, language).map_err(Refused::failed)? {
    None => return Ok(given.trim().to_owned()),
    Some(found) => found,
  };
  let found = unconverted::found(written, given, language).map_err(Refused::failed)?.unwrap_or(failed);

  Err(Refused::new(StatusCode::UNPROCESSABLE_ENTITY, "unconverted-run", found.to_string()))
}

// A line as it is taken in: what the mechanical conversion made of its written words, the words the voice is handed,
// and the stage they came from (`docs/boundary-api.md`, 「The spoken words」). A caller that wrote `spoken` itself is
// the first word, held to the check against the conversion's line; where it wrote none, the conversion's own words are
// the spoken words as they stand, whatever it left in its own letters and whatever the check finds in them, which the
// line's record keeps. A name table that will not answer leaves the line unconverted here: its speaking converts it
// again, asked again as every other wait is, and the caller's words stand to the check against its written words
// meanwhile.
async fn words_of(
  context: &Context,
  text: String,
  given: Option<&str>,
  language: Language,
  asked_by: Option<String>,
) -> Result<Words, Refused> {
  let conversion = match crate::speech::spoken::converted(context, language, &text).await {
    Ok(made) => Some(made),
    Err(crate::speech::spoken::NotConverted::Table(_)) => None,
    Err(crate::speech::spoken::NotConverted::Unfilled(why)) => return Err(Refused::failed(why)),
  };
  let (spoken, found, from) = match (given, &conversion) {
    (Some(given), _) => (
      Some(checked_spoken(&text, conversion.as_ref(), given, language)?),
      None,
      Some(SpokenFrom::Caller),
    ),
    (None, Some(held)) => {
      let made = crate::speech::spoken::mechanical(held, language).map_err(unspeakable)?;

      (Some(made.words), made.found.map(|found| found.to_string()), Some(SpokenFrom::Code))
    }
    (None, None) => (None, None, None),
  };

  Ok(Words {
    text,
    spoken,
    language,
    asked_by,
    conversion,
    found,
    from,
  })
}

// Why a line's converted words are refused.
fn unspeakable(why: crate::speech::spoken::Unspeakable) -> Refused {
  use crate::speech::spoken::{MOST_SPOKEN, Unspeakable};

  match why {
    Unspeakable::TooLong => Refused::new(
      StatusCode::UNPROCESSABLE_ENTITY,
      "spoken-too-long",
      format!("the converted words run past {MOST_SPOKEN} characters"),
    ),
    Unspeakable::Unfilled(why) => Refused::failed(why),
  }
}

// A line's two texts, the written words and the spoken words where they already stand, the language the voice
// says them in, who its caller said asks it, what the mechanical conversion gave for its written words where it ran,
// what the check found in the spoken words the conversion gave, and the stage the spoken words came from where they
// already stand.
struct Words {
  text: String,
  spoken: Option<String>,
  language: Language,
  asked_by: Option<String>,
  conversion: Option<Converted>,
  found: Option<String>,
  from: Option<SpokenFrom>,
}

// What the conversion gave for a line, as its row keeps it (`docs/store.md`, `voice_syntheses`), and what the check
// found in the words the conversion gave where they are the spoken words.
fn record(conversion: &Converted, found: Option<String>, from: Option<SpokenFrom>) -> Record {
  Record {
    converted: Some(conversion.line.clone()),
    changed: Some(conversion.changed.clone()),
    left_words: Some(conversion.left.clone()),
    found,
    spoken_from: from,
  }
}

// The record of a line's stages kept with its row. What the stages gave is the engine's own record of the line: a
// write that did not happen is told and the line goes on being spoken.
async fn keep_record(context: &Context, id: i64, record: &Record) {
  if let Err(why) = store::syntheses::set_record(&context.db, id, record).await {
    eprintln!("voice: synthesis {id}'s record was not kept: {why}");
  }
}

// What the journal says of where a line's spoken words came from as it is taken in.
fn origin(from: Option<SpokenFrom>) -> &'static str {
  match from {
    Some(SpokenFrom::Caller) => ", on its caller's own words",
    Some(SpokenFrom::Code) => ", on the rules' own words",
    None => ", its words left to be converted",
  }
}

// A voice of an engine the voice does not speak is kept and never spoken, so it is refused before anything is taken
// in, naming the engine its folder says and those served.
fn served_voice(row: &voices::VoiceRow) -> Result<(), Refused> {
  let engine = row.engine().map_err(Refused::failed)?;

  if POLICY.engines.contains(&engine) {
    return Ok(());
  }

  Err(Refused::new(
    StatusCode::UNPROCESSABLE_ENTITY,
    "retired-voice",
    format!(
      "{} is a {engine} voice, an engine the voice no longer speaks; it is kept and never spoken, and the voices of {} are",
      row.name,
      POLICY.engines.join(" and ")
    ),
  ))
}

// An emotion outside the policy's is refused before anything is taken in.
fn known_emotion(emotion: Option<&str>) -> Result<(), Refused> {
  match emotion {
    Some(emotion) if !POLICY.emotions.iter().any(|known| known == emotion) => Err(Refused::new(
      StatusCode::UNPROCESSABLE_ENTITY,
      "unknown-emotion",
      format!("the emotions are {}", POLICY.emotions.join(", ")),
    )),
    _ => Ok(()),
  }
}

// The words a synthesis taken in without them, its name table not answering then, is spoken with (docs/boundary-api.md,
// 「How the engine derives the spoken words」): the conversion's own, made once the table answers, the name table asked
// again as the policy paces it. They are kept as the synthesis's own with what the conversion gave; what the line waits
// on is told as the synthesis's wait. A line whose tries are spent answers why the last one failed.
async fn converted_words(context: &Context, id: i64, words: &Words) -> Result<String, String> {
  let mut told = |why: &str| {
    eprintln!("voice: synthesis {id} waits on its spoken words: {why}");
    context.waits.set(id, Wait::words(why));
  };
  let conversion =
    crate::speech::spoken::converted_again(context, words.language, &words.text, &mut told).await?;
  let made = crate::speech::spoken::mechanical(&conversion, words.language).map_err(|why| match why {
    crate::speech::spoken::Unspeakable::TooLong => {
      format!("the converted words run past {} characters", crate::speech::spoken::MOST_SPOKEN)
    }
    crate::speech::spoken::Unspeakable::Unfilled(why) => {
      format!("the spoken words could not be converted: {why}")
    }
  })?;
  let held = record(&conversion, made.found.map(|found| found.to_string()), Some(SpokenFrom::Code));

  keep_record(context, id, &held).await;

  if let Err(why) = store::syntheses::set_spoken(&context.db, id, &made.words).await {
    eprintln!("voice: synthesis {id}'s spoken words were not kept: {why}");
  }

  Ok(made.words)
}

// A line's speaking run apart from the answer, a task of the service's one runtime, which every waiting line shares;
// its stop signal stands before the task does, and a briefing's end is kept and told as its synthesis ends. A plain
// synthesis is held by its caller's reads; a briefing's is the room's and has no caller's clock.
fn speak_apart(
  context: Arc<Context>,
  events: Events,
  synthesis: i64,
  briefing: Option<i64>,
  voice: voices::VoiceRow,
  words: Words,
) {
  let stop = context.stops.watch(synthesis);

  // Named before the speaking first tells it, so no read finds a synthesis that has not ended waiting on nothing.
  let first = match words.spoken {
    Some(_) => first_wait(&voice),
    None => Some(Wait::words(crate::speech::spoken::CONVERTING)),
  };

  if let Some(wait) = first {
    context.waits.set(synthesis, wait);
  }

  match briefing {
    Some(briefing) => {
      tokio::spawn(brief(context, events, briefing, synthesis, voice, words, stop));
    }
    None => {
      tokio::spawn(async move {
        speak(context, events, synthesis, voice, words, stop, Caller::Held).await;
      });
    }
  }
}

// What a line whose spoken words stand waits on first: its voice's speech API. A voice with none fails as it is
// spoken, which tells why.
fn first_wait(voice: &voices::VoiceRow) -> Option<Wait> {
  api::of(voice).ok().map(|speech| Wait::speech(&speech.address))
}

// Whether a synthesis is held by its caller's reads, and so ends once its caller is gone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Caller {
  Held,
  Room,
}

// How a synthesis's speaking came to its end: its own, its stop, or its caller gone.
enum Ended {
  Own,
  Stopped,
  CallerGone,
}

// One synthesis spoken unless its stop signal or its caller's clock comes first: either drops its speaking where it
// stands, the derivation or the call of its speech API, and closes that call. The stop's own route has written and
// told its end; a caller gone fails the synthesis here, saying so. Answers whether it ran to its own end.
async fn speak(
  context: Arc<Context>,
  events: Events,
  id: i64,
  voice: voices::VoiceRow,
  words: Words,
  stop: CancellationToken,
  caller: Caller,
) -> bool {
  let ended = tokio::select! {
    () = speak_line(&context, events.clone(), id, voice, words) => Ended::Own,
    () = stop.cancelled() => Ended::Stopped,
    () = caller_gone(&context.clocks, &context.reads, id), if caller == Caller::Held => Ended::CallerGone,
  };

  context.stops.forget(id);
  context.reads.forget(id);

  let caller_gone = match ended {
    Ended::Own => return true,
    Ended::Stopped => false,
    Ended::CallerGone => true,
  };

  let stood = context.waits.stood(id);

  context.waits.clear(id);

  if caller_gone {
    let why = gone(&context.clocks);

    failed(&context, events, id, stood.as_deref(), &why).await;
  } else {
    eprintln!("voice: synthesis {id} stopped{}", standing(stood.as_deref()));
  }

  false
}

// Why work its caller no longer reads failed.
fn gone(clocks: &Clocks) -> String {
  format!("its caller has gone, not having read it for {}", node::span(clocks.caller_gone))
}

// Ends once the caller of the synthesis or transcription `reads` knows by `id` has not read it for the caller's
// clock, counted from its last read.
async fn caller_gone(clocks: &Clocks, reads: &Reads, id: i64) {
  loop {
    let now = clocks.now();
    let due = reads.last(id).unwrap_or(now) + clocks.caller_gone;

    if now >= due {
      return;
    }

    clocks.until(due).await;
  }
}

// Where a synthesis stood as it ended, as its journal line names it after its end's word; nothing where it waited on
// nothing or its reason says it all.
fn standing(stood: Option<&str>) -> String {
  stood.map(|stood| format!(" {stood}")).unwrap_or_default()
}

// A synthesis failed with its reason, written to the journal with where it stood and, where it had not ended
// meanwhile, told as its end under the same hold of the event log as its failure is written.
async fn failed(context: &Context, events: Events, id: i64, stood: Option<&str>, why: &str) {
  eprintln!("voice: synthesis {id} failed{}: {why}", standing(stood));

  let writing = events.write().await;

  match store::syntheses::fail(&context.db, id, why).await {
    Ok(true) => {
      let _ = ended_synthesis(&writing, &context.db, id).await;
    }
    Ok(false) => {}
    Err(why) => eprintln!("voice: synthesis {id}'s failure was not written: {why}"),
  }
}

// One synthesis spoken by its voice's speech API, its state, what it waits on and the event of its end told as they
// come. A synthesis that ended meanwhile, stopped, takes no state and tells no end of its own.
async fn speak_line(context: &Context, events: Events, id: i64, voice: voices::VoiceRow, words: Words) {
  let text = match &words.spoken {
    Some(spoken) => spoken.clone(),
    None => match converted_words(context, id, &words).await {
      Ok(derived) => derived,
      Err(why) => {
        context.waits.clear(id);

        return failed(context, events, id, None, &why).await;
      }
    },
  };
  let out = sound_path(context, id);
  if let Some(folder) = out.parent().map(std::path::Path::to_path_buf) {
    let _ = tokio::fs::create_dir_all(folder).await;
  }

  let spoken = speak_by_api(context, &events, id, &voice, &text, &out).await;

  context.waits.clear(id);

  let Spoken { address, sound } = match spoken {
    Ok(spoken) => spoken,
    Err(why) => return failed(context, events, id, None, &why).await,
  };
  let duration_ms = match synth::sound_seconds(&out).await {
    Ok(seconds) => Some((seconds * 1_000.0).round().max(0.0) as i64),
    Err(why) => {
      drop(sound);

      return failed(context, events, id, None, &why).await;
    }
  };

  let writing = events.write().await;

  match store::syntheses::set_state(&context.db, id, SynthesisState::Done, duration_ms).await {
    Ok(true) => {
      let sound_ms = duration_ms.unwrap_or_default();

      eprintln!("voice: synthesis {id} done by the speech API at {address}: {sound_ms} ms of sound");

      let _ = ended_synthesis(&writing, &context.db, id).await;

      sound.finish();
    }
    Ok(false) => {}
    Err(why) => eprintln!("voice: synthesis {id} was spoken but its state was not written: {why}"),
  }
}

// A line's sound kept at its place, its speech API's address, and the writer a reader of the growing file follows
// until it is finished.
struct Spoken {
  address: String,
  sound: Sounding,
}

// The line asked of its voice's speech API and its answer written to `out` as it comes; the synthesis is told
// sounding as its first sound stands. A failure after the first sound removes the file. No card is asked for it here.
async fn speak_by_api(
  context: &Context,
  events: &Events,
  id: i64,
  voice: &voices::VoiceRow,
  text: &str,
  out: &std::path::Path,
) -> Result<Spoken, String> {
  let speech = api::of(voice)?;

  context.waits.set(id, Wait::speech(&speech.address));
  eprintln!("voice: synthesis {id} asked of the speech API at {}", speech.address);

  let _ = store::syntheses::set_state(&context.db, id, SynthesisState::Speaking, None).await;
  let key = speech.key(&context.settings).map_err(|why| why.to_string())?;
  let asked = std::time::Instant::now();
  let mut answering = api::speak(
    &context.clocks,
    &speech.address,
    key.as_deref(),
    &api::Line {
      model: &speech.model,
      voice: &speech.voice,
      input: text,
      passage: None,
    },
    api::SoundFormat::Opus,
  )
  .await
  .map_err(|why| why.to_string())?;
  let unwritten = |why: std::io::Error| format!("the speech API's sound could not be written: {why}");
  let mut sound = context.sounds.begin(id, out).await.map_err(unwritten)?;

  sound.write(&answering.first).await.map_err(unwritten)?;

  let mut timings: SoundTimings = answering
    .timing
    .as_deref()
    .and_then(|said| serde_json::from_str(said).ok())
    .unwrap_or_default();

  timings.asked_ms = Some(asked.elapsed().as_millis() as i64);
  told_sounding(context, events, id, &timings).await;

  while let Some(bytes) = answering.next(&context.clocks).await.map_err(|why| why.to_string())? {
    sound.write(&bytes).await.map_err(unwritten)?;
  }

  Ok(Spoken {
    address: speech.address,
    sound,
  })
}

// A synthesis's first sound kept and told as `synthesis.sounding`, and its briefing's as `briefing.sounding`, in the one
// hold of the event log; a synthesis that ended meanwhile tells nothing.
async fn told_sounding(context: &Context, events: &Events, id: i64, timings: &SoundTimings) {
  let writing = events.write().await;
  let db = &context.db;

  match store::syntheses::set_sounding(db, id, crate::now_ms(), timings).await {
    Ok(true) => {}
    Ok(false) => return,
    Err(why) => return eprintln!("voice: synthesis {id}'s first sound was not written: {why}"),
  }

  match store::syntheses::get(db, id).await {
    Ok(Some(row)) => {
      if let Err(why) = writing.record(SYNTHESIS_SOUNDING, &row.synthesis()).await {
        eprintln!("voice: synthesis {id}'s first sound was not published: {why}");
      }
    }
    Ok(None) => return,
    Err(why) => return eprintln!("voice: synthesis {id} was not read back: {why}"),
  }

  let briefing = match store::briefings::of_synthesis(db, id).await {
    Ok(Some(briefing)) => store::briefings::get(db, briefing).await,
    Ok(None) => return,
    Err(why) => Err(why),
  };

  match briefing {
    Ok(Some(row)) => {
      if let Err(why) = writing.record(BRIEFING_SOUNDING, &row.briefing).await {
        eprintln!("voice: briefing {}'s first sound was not published: {why}", row.briefing.id);
      }
    }
    Ok(None) => {}
    Err(why) => eprintln!("voice: the briefing of synthesis {id} was not read back: {why}"),
  }
}

// A synthesis's end told as `synthesis.ended`, within the hold its end was written under.
async fn ended_synthesis(
  writing: &Writing<'_>,
  db: &sea_orm::DatabaseConnection,
  id: i64,
) -> Result<(), Refused> {
  let Some(row) = store::syntheses::get(db, id).await? else {
    return Ok(());
  };

  writing.record(SYNTHESIS_ENDED, &row.synthesis()).await?;

  Ok(())
}

fn sound_path(context: &Context, id: i64) -> PathBuf {
  context.settings.voice_folder().join("syntheses").join(format!("{id}.ogg"))
}

/// `GET /syntheses/{synthesisId}`.
async fn read_synthesis(
  State(served): State<Served>,
  Path(id): Path<i64>,
) -> Result<Json<Synthesis>, Refused> {
  let row = store::syntheses::get(&served.context.db, id)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no synthesis {id}")))?;

  Ok(Json(read_by_caller(&served.context, &row)))
}

// A read of a synthesis that has not ended starts its caller's clock again; an ended one has no clock left.
fn caller_read(context: &Context, row: &store::syntheses::Row) {
  if matches!(row.state, SynthesisState::Waiting | SynthesisState::Speaking) {
    context.reads.read(row.id, context.clocks.now());
  }
}

// A synthesis as its caller reads it: what it waits on where it has not ended, its state the one that wait makes it,
// since the store's is written a moment after the wait changes, and the read starting its caller's clock again
// (docs/boundary-api.md, 「What it waits on」, 「The clocks」).
fn read_by_caller(context: &Context, row: &store::syntheses::Row) -> Synthesis {
  caller_read(context, row);

  waited(context, row.synthesis())
}

// A synthesis with what it waits on where it has not ended, its state the one that wait makes it.
fn waited(context: &Context, mut synthesis: Synthesis) -> Synthesis {
  if let Some((wait, said)) = context.waits.of(synthesis.id)
    && matches!(synthesis.state, SynthesisState::Waiting | SynthesisState::Speaking)
  {
    synthesis.state = wait.on.state();
    synthesis.wait = Some(wait);
    synthesis.waiting_on = Some(said);
  }

  synthesis
}

// The sound a synthesis is making as this process makes it, answered whole from its start and on as it grows, ended
// where it ends and cut where it is broken off; it ignores a `Range`, since its length is not known.
fn growing(context: &Context, synthesis: i64, kept: &std::path::Path) -> Option<Response> {
  let follow = context.sounds.follow(synthesis)?;
  let body = axum::body::Body::from_stream(follow.stream(kept.to_path_buf()));

  Some(([(header::CONTENT_TYPE, "audio/ogg")], body).into_response())
}

/// `GET /syntheses/{synthesisId}/sound`.
async fn synthesis_sound(
  State(served): State<Served>,
  Path(id): Path<i64>,
  request: Request,
) -> Result<Response, Refused> {
  let row = store::syntheses::get(&served.context.db, id)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no synthesis {id}")))?;

  caller_read(&served.context, &row);

  let kept = sound_path(&served.context, id);

  if let Some(growing) = growing(&served.context, id, &kept) {
    return Ok(growing);
  }

  if row.state != SynthesisState::Done {
    return Err(Refused::not_found(format!("synthesis {id} has no sound yet")));
  }

  if !kept.is_file() {
    return Err(Refused::not_found(format!("synthesis {id} has no sound")));
  }

  let mime = "audio/ogg".parse().expect("a mime type");
  let answered = ServeFile::new_with_mime(&kept, &mime).oneshot(request).await.map_err(Refused::failed)?;

  Ok(answered.into_response())
}

/// `POST /briefings`: a line spoken for a room, answered at once, its synthesis speaking apart and its end told
/// as `briefing.ended`.
async fn create_briefing(
  State(served): State<Served>,
  read: Result<Json<NewBriefing>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  if asked.text.trim().is_empty() {
    return Err(Refused::bad_request("a briefing speaks a text; this one is empty"));
  }

  within_bounds(&asked.text, asked.spoken.as_deref())?;

  if asked.kind.names_its_line() && asked.message_id.is_none() {
    return Err(Refused::bad_request("a full reading names the line it reads"));
  }

  let key = checked_key(asked.key.as_deref())?;

  if let Some(key) = key
    && let Some(held) = store::syntheses::keyed(&served.context.db, key).await?
  {
    return held_briefing(&served, &held).await;
  }

  let voice = voices::voice(&served.context.db, &asked.voice_name)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no voice {}", asked.voice_name)))?;

  served_voice(&voice)?;
  known_emotion(asked.emotion.as_deref())?;

  let db = &served.context.db;
  let script = spoken::finished_script(&spoken::spoken_script(&asked.text));
  let script = if script.trim().is_empty() { asked.text.trim().to_owned() } else { script };
  let language = line_language(asked.language.as_deref(), &script, &voice)?;
  let words =
    words_of(&served.context, script, asked.spoken.as_deref(), language, asked.asked_by.clone()).await?;
  let at = crate::now_ms();
  // Held from the rows' insert to their events, so no change told of them, a stop's above all, is numbered before
  // their creation.
  let writing = served.events.write().await;
  let taken = store::syntheses::Asked {
    voice_name: &asked.voice_name,
    text: &words.text,
    spoken: words.spoken.as_deref(),
    language: language.code(),
    emotion: asked.emotion.as_deref(),
    key,
    asked_by: asked.asked_by.as_deref(),
    at,
  };
  let synthesis_id = match store::syntheses::insert(db, &taken).await? {
    store::syntheses::Taken::New(id) => id,
    store::syntheses::Taken::Held(held) => {
      drop(writing);

      return held_briefing(&served, &held).await;
    }
  };
  let id = store::briefings::insert(
    db,
    &store::briefings::Taken {
      chat_id: asked.chat_id,
      message_id: asked.message_id,
      kind: asked.kind,
      title: asked.title.as_deref().map(str::trim).filter(|title| !title.is_empty()),
      synthesis_id,
      plays: asked.plays.unwrap_or(true),
      at,
    },
  )
  .await?;
  let briefing = briefing_of(db, id).await?;

  if let Some(synthesis) = store::syntheses::get(db, synthesis_id).await? {
    writing.record(SYNTHESIS_CREATED, &synthesis.synthesis()).await?;
  }
  writing.record(BRIEFING_CREATED, &briefing).await?;
  drop(writing);

  eprintln!(
    "voice: synthesis {synthesis_id} taken in for briefing {id}, in {} ({}){}",
    voice.name,
    words.language.code(),
    origin(words.from)
  );

  if let Some(conversion) = &words.conversion {
    keep_record(&served.context, synthesis_id, &record(conversion, words.found.clone(), words.from)).await;
  }

  speak_apart(Arc::clone(&served.context), served.events.clone(), synthesis_id, Some(id), voice, words);

  Ok((StatusCode::CREATED, Json(briefing)).into_response())
}

/// Every line a stopped process left unspoken taken up (docs/boundary-api.md, 「Syntheses」): each synthesis still
/// `waiting` or `speaking` spoken again from its words in the language it was taken in with, a briefing's ended as
/// its synthesis ends, and one whose voice is gone or not served, or that recorded no language, failed. Answers how many were taken up.
pub async fn take_up(context: Arc<Context>, events: Events) -> Result<usize, StoreError> {
  let db = &context.db;
  let mut taken = 0;

  for row in store::syntheses::unfinished(db).await? {
    let id = row.id;
    let voice = voices::voice(db, &row.voice_name).await?.filter(|voice| served_voice(voice).is_ok());
    let language = row.language.as_deref().and_then(Language::parse);
    let (Some(voice), Some(language)) = (voice, language) else {
      let why = match row.language.as_deref() {
        None => "no language was recorded for it when it was taken in".to_owned(),
        Some(named) if Language::parse(named).is_none() => {
          format!("the language {named} it was taken in with is none the spoken words know")
        }
        Some(_) => format!("its voice {} is gone or not served", row.voice_name),
      };

      failed(&context, events.clone(), id, None, &why).await;

      if let Ok(Some(briefing)) = store::briefings::of_synthesis(db, id).await {
        end_briefing(db, &events, briefing, None).await;
      }

      continue;
    };

    let _ = store::syntheses::set_state(db, id, SynthesisState::Waiting, None).await;

    context.reads.read(id, context.clocks.now());
    eprintln!(
      "voice: synthesis {id} taken up from an earlier process, in {} ({})",
      voice.name,
      language.code()
    );

    let briefing = store::briefings::of_synthesis(db, id).await?;
    let words = Words {
      text: row.text,
      spoken: row.spoken,
      language,
      asked_by: row.asked_by,
      // A line an earlier process left carries no conversion of this process's: its speaking runs the conversion
      // again and keeps what it gives (docs/boundary-api.md, 「How the engine derives the spoken words」).
      conversion: None,
      found: None,
      from: row.record.spoken_from,
    };

    speak_apart(Arc::clone(&context), events.clone(), id, briefing, voice, words);
    taken += 1;
  }

  Ok(taken)
}

// One briefing spoken as its synthesis is, and its end kept and told; a briefing stopped meanwhile keeps the end its
// stop wrote and told.
async fn brief(
  context: Arc<Context>,
  events: Events,
  id: i64,
  synthesis_id: i64,
  voice: voices::VoiceRow,
  words: Words,
  stop: CancellationToken,
) {
  if !speak(Arc::clone(&context), events.clone(), synthesis_id, voice, words, stop, Caller::Room).await {
    return;
  }

  let db = &context.db;
  let spoken = store::syntheses::get(db, synthesis_id).await.ok().flatten();
  let sound = sound_path(&context, synthesis_id).to_string_lossy().into_owned();
  let done = spoken
    .as_ref()
    .filter(|row| row.state == SynthesisState::Done)
    .map(|row| (row.duration_ms.unwrap_or(0) as f64 / 1_000.0, sound.as_str()));

  end_briefing(db, &events, id, done).await;
}

// A briefing's end written, done where `done` gives its sound's length and place, and told as `briefing.ended` under
// the same hold of the event log; one that has ended already, by its stop, keeps that end and is not told again.
async fn end_briefing(
  db: &sea_orm::DatabaseConnection,
  events: &Events,
  id: i64,
  done: Option<(f64, &str)>,
) {
  let writing = events.write().await;

  match store::briefings::ended(db, id, crate::now_ms(), done).await {
    Ok(true) => {}
    Ok(false) => return,
    Err(why) => {
      eprintln!("voice: briefing {id}'s end was not written: {why}");
      return;
    }
  }

  match store::briefings::get(db, id).await {
    Ok(Some(row)) => {
      if let Err(why) = writing.record(BRIEFING_ENDED, &row.briefing).await {
        eprintln!("voice: briefing {id}'s end was not published: {why}");
      }
    }
    Ok(None) => {}
    Err(why) => eprintln!("voice: briefing {id} was not read back: {why}"),
  }
}

async fn briefing_of(db: &sea_orm::DatabaseConnection, id: i64) -> Result<Briefing, Refused> {
  store::briefings::get(db, id)
    .await?
    .map(|row| row.briefing)
    .ok_or_else(|| Refused::not_found(format!("there is no briefing {id}")))
}

/// `GET /briefings`.
async fn list_briefings(
  State(served): State<Served>,
  read: Result<Query<BriefingQuery>, QueryRejection>,
) -> Result<Json<Page<Briefing>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let mut items: Vec<Briefing> = store::briefings::page(&served.context.db, &query, limit + 1)
    .await?
    .into_iter()
    .map(|row| row.briefing)
    .collect();
  let more = items.len() > limit;

  items.truncate(limit);

  Ok(Json(Page { items, more }))
}

/// `GET /briefings/{briefingId}`.
async fn read_briefing(
  State(served): State<Served>,
  Path(id): Path<i64>,
) -> Result<Json<Briefing>, Refused> {
  Ok(Json(briefing_of(&served.context.db, id).await?))
}

/// `POST /briefings/{briefingId}/line`: the line a summary speaks named, or the summary let go without one.
async fn name_line(
  State(served): State<Served>,
  Path(id): Path<i64>,
  read: Result<Json<BriefingLine>, JsonRejection>,
) -> Result<Json<Briefing>, Refused> {
  let asked = body_of(read)?;
  let db = &served.context.db;
  let standing = briefing_of(db, id).await?;

  if standing.kind.names_its_line() {
    return Err(Refused::new(
      StatusCode::CONFLICT,
      "conflict",
      format!("briefing {id} is a full reading, whose line is never moved"),
    ));
  }

  let writing = served.events.write().await;

  store::briefings::set_line(db, id, asked.message_id).await?;

  let briefing = briefing_of(db, id).await?;

  writing.record(BRIEFING_CHANGED, &briefing).await?;

  Ok(Json(briefing))
}

/// `POST /briefings/stop`: every briefing of a room and a kind, or of every room and every kind, that has not ended
/// stopped at once, its speaking ended where it runs, each told as it ends, and then the stop itself told for the
/// listeners to fall silent.
async fn stop_briefings(
  State(served): State<Served>,
  read: Result<Json<BriefingStop>, JsonRejection>,
) -> Result<Json<Page<Briefing>>, Refused> {
  let asked = body_of(read)?;
  let db = &served.context.db;
  let writing = served.events.write().await;
  let stopped = store::briefings::stop(db, asked.chat_id, asked.kind, crate::now_ms()).await?;

  for one in &stopped {
    served.context.stops.stop(one.synthesis);
  }

  let mut items = Vec::with_capacity(stopped.len());

  for one in &stopped {
    if let Some(synthesis) = store::syntheses::get(db, one.synthesis).await? {
      writing.record(SYNTHESIS_ENDED, &synthesis.synthesis()).await?;
    }

    let briefing = briefing_of(db, one.briefing).await?;

    writing.record(BRIEFING_ENDED, &briefing).await?;
    items.push(briefing);
  }

  let told = BriefingsStopped {
    chat_id: asked.chat_id,
    kind: asked.kind,
    briefing_ids: stopped.iter().map(|one| one.briefing).collect(),
  };

  writing.record(BRIEFINGS_STOPPED, &told).await?;

  Ok(Json(Page { items, more: false }))
}

/// `GET /briefings/{briefingId}/sound`.
async fn briefing_sound(
  State(served): State<Served>,
  Path(id): Path<i64>,
  request: Request,
) -> Result<Response, Refused> {
  let briefing = briefing_of(&served.context.db, id).await?;
  let Some(synthesis_id) = briefing.synthesis_id else {
    return Err(Refused::not_found(format!("briefing {id} has no sound the engine keeps")));
  };
  let kept = sound_path(&served.context, synthesis_id);

  if let Some(growing) = growing(&served.context, synthesis_id, &kept) {
    return Ok(growing);
  }

  if briefing.state != SynthesisState::Done {
    return Err(Refused::not_found(format!("briefing {id} has no sound the engine keeps")));
  }

  if !kept.is_file() {
    return Err(Refused::not_found(format!("briefing {id} has no sound")));
  }

  let mime = "audio/ogg".parse().expect("a mime type");
  let answered = ServeFile::new_with_mime(&kept, &mime).oneshot(request).await.map_err(Refused::failed)?;

  Ok(answered.into_response())
}

/// `POST /transcriptions`.
async fn create_transcription(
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
async fn hear(context: &Context, id: i64, language: &str, files: &[String]) -> Result<String, String> {
  let _ = store::transcriptions::set_running(&context.db, id).await;
  let clocks = &context.clocks;

  clocks
    .within(clocks.transcription, synth::transcribe(language, files, &context.settings))
    .await
    .unwrap_or_else(|| Err(format!("it was not heard within {}", node::span(clocks.transcription))))
}

/// `GET /transcriptions/{transcriptionId}`.
async fn read_transcription(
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

/// `POST /encodings`: a reference recording encoded into a sound here and now, answered once it stands.
async fn create_encoding(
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

/// `POST /script-readings`.
async fn create_script_reading(
  State(_served): State<Served>,
  read: Result<Json<NewScriptReading>, JsonRejection>,
) -> Result<Json<ScriptReading>, Refused> {
  let asked = body_of(read)?;

  if let Some(language) = &asked.language
    && Language::parse(language).is_none()
  {
    return Err(Refused::bad_request(format!("there is no language {language}")));
  }

  let script = spoken::spoken_script(&asked.text);
  let sentences = sentences_of(&script);

  Ok(Json(ScriptReading { script, sentences }))
}

/// `POST /spoken-conversions`: what the mechanical conversion makes of a line and the words the voice would be handed,
/// the caller's own where it gave a line that passes the check. It asks no model and keeps nothing.
async fn create_spoken_conversion(
  State(served): State<Served>,
  read: Result<Json<NewSpokenConversion>, JsonRejection>,
) -> Result<Json<SpokenConversion>, Refused> {
  let asked = body_of(read)?;
  let script = spoken::finished_script(&spoken::spoken_script(&asked.text));
  let script = if script.trim().is_empty() { asked.text.trim().to_owned() } else { script };
  let language = match asked.language.as_deref() {
    Some(named) => {
      Language::parse(named).ok_or_else(|| Refused::bad_request(format!("there is no language {named}")))?
    }
    None => Language::of_line(&script).unwrap_or(Language::Ko),
  };
  let conversion = crate::speech::spoken::converted(&served.context, language, &script).await.map_err(
    |why| match why {
      crate::speech::spoken::NotConverted::Table(why) => Refused::failed(why),
      crate::speech::spoken::NotConverted::Unfilled(why) => Refused::failed(why),
    },
  )?;
  let made = crate::speech::spoken::mechanical(&conversion, language).map_err(unspeakable)?;
  let said = match asked.spoken.as_deref() {
    Some(given) => checked_spoken(&script, Some(&conversion), given, language)?,
    None => made.words,
  };

  Ok(Json(SpokenConversion {
    language: language.code().to_owned(),
    converted: conversion.line,
    changed: conversion.changed,
    left: conversion.left,
    found: made.found.map(|found| found.to_string()),
    spoken: said,
  }))
}

/// `GET /voice-names`.
async fn list_voice_names(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<VoiceName>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let mut items =
    voices::said_names_after(&served.context.db, query.after.as_deref(), limit as i64 + 1).await?;
  let more = items.len() > limit;

  items.truncate(limit);

  Ok(Json(Page { items, more }))
}

// What a reading may not carry: a Korean reading with a roman letter would send its line back to the conversion for
// the very word it was meant to settle, an English reading with Hangul would turn an English line into a Korean one,
// and a row with neither reading says nothing.
fn reading_refusal(ko: &str, en: &str) -> Option<String> {
  if ko.chars().any(|character| character.is_ascii_alphabetic()) {
    return Some(format!("a Korean reading is written without roman letters: {ko}"));
  }

  if crate::script::spoken::holds_korean(en) {
    return Some(format!("an English reading is written without Hangul: {en}"));
  }

  if ko.is_empty() && en.is_empty() {
    return Some("a name with no reading in either language is taken off with DELETE".to_owned());
  }

  None
}

/// `PUT /voice-names/{written}`: the row of a spelling written, made where it has none.
async fn set_voice_name(
  State(served): State<Served>,
  Path(written): Path<String>,
  read: Result<Json<NewVoiceName>, JsonRejection>,
) -> Result<Json<VoiceName>, Refused> {
  let asked = body_of(read)?;
  let written = written.trim();
  let (ko, en) = (asked.ko.trim(), asked.en.trim());

  if written.is_empty() {
    return Err(Refused::bad_request("the spelling is empty"));
  }

  if let Some(why) = reading_refusal(ko, en) {
    return Err(Refused::new(StatusCode::UNPROCESSABLE_ENTITY, "refused-reading", why));
  }

  let row = VoiceName {
    written: written.to_owned(),
    ko: ko.to_owned(),
    en: en.to_owned(),
  };

  Ok(Json(voices::set_name(&served.context.db, &row, crate::now_ms() / 1000).await?))
}

/// `DELETE /voice-names/{written}`: the row of a spelling taken off; a seed taken off is not given again.
async fn remove_voice_name(
  State(served): State<Served>,
  Path(written): Path<String>,
) -> Result<StatusCode, Refused> {
  if voices::remove_name(&served.context.db, written.trim()).await? {
    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("the table holds no name spelt {written}")))
}

/// `GET /hearing-corrections`.
async fn list_hearing_corrections(
  State(served): State<Served>,
  read: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<Page<HearingCorrection>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let mut items =
    hearing_corrections::corrections_after(&served.context.db, query.after.as_deref(), limit as i64 + 1)
      .await?;
  let more = items.len() > limit;

  items.truncate(limit);

  Ok(Json(Page { items, more }))
}

// One side of a hearing correction: its words parted by single spaces, neither none nor past the longest kept.
fn correction_words(side: &str, words: &str) -> Result<String, Refused> {
  let words = words.split_whitespace().collect::<Vec<_>>().join(" ");

  match words.chars().count() {
    0 => Err(Refused::bad_request(format!("{side} is empty"))),
    1..=MOST_CORRECTION => Ok(words),
    _ => Err(Refused::bad_request(format!("{side} is longer than {MOST_CORRECTION} characters"))),
  }
}

/// `PUT /hearing-corrections/{heard}`: what was said for a misheard word, its row made where it has none.
async fn set_hearing_correction(
  State(served): State<Served>,
  Path(heard): Path<String>,
  read: Result<Json<NewHearingCorrection>, JsonRejection>,
) -> Result<Json<HearingCorrection>, Refused> {
  let asked = body_of(read)?;
  let heard = correction_words("heard", &heard)?;
  let meant = correction_words("meant", &asked.meant)?;

  if heard == meant {
    return Err(Refused::bad_request("heard and meant are the same words"));
  }

  Ok(Json(
    hearing_corrections::set_correction(&served.context.db, &heard, &meant, crate::now_ms()).await?,
  ))
}

/// `DELETE /hearing-corrections/{heard}`.
async fn remove_hearing_correction(
  State(served): State<Served>,
  Path(heard): Path<String>,
) -> Result<StatusCode, Refused> {
  let heard = heard.split_whitespace().collect::<Vec<_>>().join(" ");

  if hearing_corrections::remove_correction(&served.context.db, &heard).await? {
    return Ok(StatusCode::NO_CONTENT);
  }

  Err(Refused::not_found(format!("no correction is kept for {heard}")))
}

// A script's sentences: the text cut after each end mark that closes a sentence, its own marks kept. A mark
// inside a figure or an address closes nothing.
fn sentences_of(script: &str) -> Vec<String> {
  let mut sentences = Vec::new();
  let mut current = String::new();
  let mut characters = script.chars().peekable();

  while let Some(character) = characters.next() {
    current.push(character);

    let end = matches!(character, '.' | '!' | '?' | '。' | '！' | '？' | '…')
      && characters.peek().is_none_or(|next| next.is_whitespace());

    if end {
      if !current.trim().is_empty() {
        sentences.push(current.trim().to_owned());
      }
      current.clear();
    }
  }

  if !current.trim().is_empty() {
    sentences.push(current.trim().to_owned());
  }

  sentences
}

// The voices installed on a node's speech server; none where the node or its server does not answer, or the settings
// name no speech server.
async fn installed_on(context: &Context, name: String) -> Option<Vec<String>> {
  let server = context.settings.speech_server.as_ref()?;
  let shell = node::node_shell(&context.units, name, &context.clocks).await.ok()?;

  api::voices(&context.clocks, &server.address, &shell).await.ok()
}

/// `GET /voice-servers`.
async fn list_voice_servers(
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
