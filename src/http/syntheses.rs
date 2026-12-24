//! Syntheses: a line checked and taken in, and read back with its sound.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::speaking::{ByService, sound_path, speak_apart};
use super::{Refused, Served, body_of};
use crate::context::Context;
use crate::events::SYNTHESIS_CREATED;
use crate::policy::POLICY;
use crate::script::convert::Converted;
use crate::script::reading::Language;
use crate::script::unconverted;
use crate::speech::alerts::Placed;
use crate::store::syntheses::{Record, SpokenFrom};
use crate::store::{self, voices};
use crate::wire::{NewSynthesis, Synthesis, SynthesisState};

/// `POST /syntheses`.
pub(super) async fn create_synthesis(
  State(served): State<Served>,
  read: Result<Json<NewSynthesis>, JsonRejection>,
) -> Result<Response, Refused> {
  let asked = body_of(read)?;

  if asked.text.trim().is_empty() {
    return Err(Refused::bad_request("a synthesis speaks a text; this one is empty"));
  }

  within_bounds(&asked.text, asked.spoken.as_deref())?;

  let (key, held) = held_under(&served, asked.key.as_deref()).await?;

  if let Some(held) = held {
    return Ok((StatusCode::OK, Json(read_by_caller(&served.context, &held))).into_response());
  }

  let row = asked_voice(&served, &asked.voice_name, asked.emotion.as_deref()).await?;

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
    service: None,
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

// A caller's key, held to its shape, and the synthesis already taken in under it.
pub(super) async fn held_under<'a>(
  served: &Served,
  key: Option<&'a str>,
) -> Result<(Option<&'a str>, Option<store::syntheses::Row>), Refused> {
  let key = checked_key(key)?;
  let held = match key {
    Some(key) => store::syntheses::keyed(&served.context.db, key).await?,
    None => None,
  };

  Ok((key, held))
}

// The voice a new line asks for, refused before anything is taken in where there is none, where it is not served, or
// where the emotion asked is unknown.
pub(super) async fn asked_voice(
  served: &Served,
  name: &str,
  emotion: Option<&str>,
) -> Result<voices::VoiceRow, Refused> {
  let row = voices::voice(&served.context.db, name)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no voice {name}")))?;

  served_voice(&row)?;
  known_emotion(emotion)?;

  Ok(row)
}

// The most characters of written words a line is taken in with.
const MOST_TEXT: usize = 10_000;

// How long the name of a passage may be.
const MOST_PASSAGE: usize = 64;

// A line's written words and the spoken words a caller gave, held to the bounds every line taken in is spoken within
// whatever its length (docs/boundary-api.md, 「Syntheses」).
pub(super) fn within_bounds(text: &str, spoken: Option<&str>) -> Result<(), Refused> {
  if text.chars().count() > MOST_TEXT {
    return Err(Refused::bad_request(format!("a text is at most {MOST_TEXT} characters")));
  }

  let most_spoken = crate::speech::spoken::MOST_SPOKEN;

  if spoken.is_some_and(|words| words.chars().count() > most_spoken) {
    return Err(Refused::bad_request(format!("spoken words are at most {most_spoken} characters")));
  }

  Ok(())
}

pub(super) fn within_passage(passage: Option<&str>) -> Result<(), Refused> {
  if passage.is_some_and(|name| !(1..=MOST_PASSAGE).contains(&name.chars().count())) {
    return Err(Refused::bad_request(format!("a passage is 1 to {MOST_PASSAGE} characters")));
  }

  Ok(())
}

// The language a line is said in (docs/boundary-api.md, 「The spoken words」): the one it names, else the one its
// written words are in, else its voice's; a voice of a language the spoken words have no check for says only lines
// that name one or whose words say one.
pub(super) fn line_language(
  named: Option<&str>,
  written: &str,
  row: &voices::VoiceRow,
) -> Result<Language, Refused> {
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
pub(super) fn checked_spoken(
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
pub(super) async fn words_of(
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
    by: None,
    alerts: vec![],
  })
}

// Why a line's converted words are refused.
pub(super) fn unspeakable(why: crate::speech::spoken::Unspeakable) -> Refused {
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
// already stand; the registered service that says it, where one was asked; and the alerts heard in it.
pub(super) struct Words {
  pub(super) text: String,
  pub(super) spoken: Option<String>,
  pub(super) language: Language,
  pub(super) asked_by: Option<String>,
  pub(super) conversion: Option<Converted>,
  pub(super) found: Option<String>,
  pub(super) from: Option<SpokenFrom>,
  pub(super) by: Option<ByService>,
  pub(super) alerts: Vec<Placed>,
}

// What the conversion gave for a line, as its row keeps it (`docs/store.md`, `voice_syntheses`), and what the check
// found in the words the conversion gave where they are the spoken words.
pub(super) fn record(conversion: &Converted, found: Option<String>, from: Option<SpokenFrom>) -> Record {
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
pub(super) async fn keep_record(context: &Context, id: i64, record: &Record) {
  if let Err(why) = store::syntheses::set_record(&context.db, id, record).await {
    eprintln!("voice: synthesis {id}'s record was not kept: {why}");
  }
}

// What the journal says of where a line's spoken words came from as it is taken in.
pub(super) fn origin(from: Option<SpokenFrom>) -> &'static str {
  match from {
    Some(SpokenFrom::Caller) => ", on its caller's own words",
    Some(SpokenFrom::Code) => ", on the rules' own words",
    None => ", its words left to be converted",
  }
}

// A voice of an engine the voice does not speak is kept and never spoken, so it is refused before anything is taken
// in, naming the engine its folder says and those served.
pub(super) fn served_voice(row: &voices::VoiceRow) -> Result<(), Refused> {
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

/// `GET /syntheses/{synthesisId}`.
pub(super) async fn read_synthesis(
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
pub(super) fn waited(context: &Context, mut synthesis: Synthesis) -> Synthesis {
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
pub(super) fn growing(context: &Context, synthesis: i64) -> Option<Response> {
  let follow = context.sounds.follow(synthesis)?;
  let kind = follow.kind();
  let body = axum::body::Body::from_stream(follow.stream());

  Some(([(header::CONTENT_TYPE, kind)], body).into_response())
}

// A kept sound's file answered as the request asks for it; `none` is the refusal where no file stands.
pub(super) async fn sound_file(
  kept: &std::path::Path,
  none: String,
  request: Request,
) -> Result<Response, Refused> {
  if !kept.is_file() {
    return Err(Refused::not_found(none));
  }

  let mime = "audio/ogg".parse().expect("a mime type");
  let answered = ServeFile::new_with_mime(kept, &mime).oneshot(request).await.map_err(Refused::failed)?;

  Ok(answered.into_response())
}

/// `GET /syntheses/{synthesisId}/sound`.
pub(super) async fn synthesis_sound(
  State(served): State<Served>,
  Path(id): Path<i64>,
  request: Request,
) -> Result<Response, Refused> {
  let row = store::syntheses::get(&served.context.db, id)
    .await?
    .ok_or_else(|| Refused::not_found(format!("there is no synthesis {id}")))?;

  caller_read(&served.context, &row);

  let kept = sound_path(&served.context, id);

  if let Some(growing) = growing(&served.context, id) {
    return Ok(growing);
  }

  if row.state != SynthesisState::Done {
    return Err(Refused::not_found(format!("synthesis {id} has no sound yet")));
  }

  sound_file(&kept, format!("synthesis {id} has no sound"), request).await
}
