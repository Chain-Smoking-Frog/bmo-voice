//! Briefings: lines spoken for a room, listed, named and stopped, and what a stopped process left taken up.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio_util::sync::CancellationToken;

use super::speaking::{ByService, HeldBy, failed, sound_path, speak, speak_apart};
use super::syntheses::{
  Words, asked_voice, growing, held_under, keep_record, line_language, origin, record, served_voice,
  sound_file, within_bounds, words_of,
};
use super::words::script_of;
use super::{Refused, Served, body_of, page, page_size, query_of, speech_services};
use crate::callers;
use crate::context::Context;
use crate::events::{
  BRIEFING_CHANGED, BRIEFING_CREATED, BRIEFING_ENDED, BRIEFINGS_STOPPED, Events, SYNTHESIS_CREATED,
  SYNTHESIS_ENDED,
};
use crate::script::reading::Language;
use crate::speech::alerts::{Placed, place_in_spoken, place_in_text};
use crate::store::{self, StoreError, voices};
use crate::wire::{
  Briefing, BriefingLine, BriefingQuery, BriefingStop, BriefingsStopped, NewBriefing, Page, SpeechKind,
  SynthesisState,
};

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

// The most alerts one line holds.
const MOST_ALERTS: usize = 8;

// Where in a line's spoken words the alerts asked with it are heard. One whose place the words do not settle is left
// out and told in the journal; where the spoken words do not stand yet, only one opening the line has a place. A line
// a registered service says holds none.
async fn placed_alerts(context: &Context, asked: &NewBriefing, words: &Words) -> Vec<Placed> {
  if asked.service.is_some() || asked.alerts.is_empty() {
    return vec![];
  }

  let names = if asked.spoken.is_none() && asked.alerts.iter().any(|alert| alert.at > 0) {
    voices::said_names(&context.db).await.unwrap_or_else(|why| {
      eprintln!("voice: the voice name table was not read for a line's alerts: {why}");
      vec![]
    })
  } else {
    vec![]
  };
  let place = |at: usize| match (&words.spoken, &asked.spoken) {
    _ if at == 0 => Some(0),
    (Some(_), Some(given)) => place_in_spoken(given, at),
    (Some(spoken), None) => place_in_text(&asked.text, at, spoken, words.language, &names),
    (None, _) => None,
  };

  asked
    .alerts
    .iter()
    .filter_map(|alert| {
      let placed = place(alert.at as usize).map(|place| Placed {
        sound: alert.sound.clone(),
        place,
      });

      if placed.is_none() {
        eprintln!(
          "voice: the alert {:?} at {} is left out: the spoken words do not settle where it is heard",
          alert.sound, alert.at
        );
      }

      placed
    })
    .collect()
}

/// `POST /briefings`: a line spoken for a room, answered at once, its synthesis speaking apart and its end told
/// as `briefing.ended`.
pub(super) async fn create_briefing(
  State(served): State<Served>,
  headers: HeaderMap,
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

  if asked.alerts.len() > MOST_ALERTS {
    return Err(Refused::bad_request(format!("a briefing holds at most {MOST_ALERTS} alerts")));
  }

  // Settled before anything is taken in, so a service the person may not use takes no line.
  let by = match asked.service {
    Some(id) => {
      let person = callers::owner(&headers)?;

      drop(speech_services::used(&served, person, id, SpeechKind::Speech).await?);

      Some(ByService {
        served: served.clone(),
        person,
        id,
      })
    }
    None => None,
  };

  let (key, held) = held_under(&served, asked.key.as_deref()).await?;

  if let Some(held) = held {
    return held_briefing(&served, &held).await;
  }

  let voice = asked_voice(&served, &asked.voice_name, asked.emotion.as_deref()).await?;

  let db = &served.context.db;
  let script = script_of(&asked.text);
  let language = line_language(asked.language.as_deref(), &script, &voice)?;
  let words =
    words_of(&served.context, script, asked.spoken.as_deref(), language, asked.asked_by.clone()).await?;
  let alerts = placed_alerts(&served.context, &asked, &words).await;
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
    service: asked.service,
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

  speak_apart(
    Arc::clone(&served.context),
    served.events.clone(),
    synthesis_id,
    Some(id),
    voice,
    Words {
      by,
      alerts,
      ..words
    },
  );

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
    // A line of a registered service is not said in its voice's place, and whom it was said for is not kept.
    let (Some(voice), Some(language), None) = (voice, language, row.service) else {
      let why = match row.language.as_deref() {
        _ if row.service.is_some() => "it was being said by a registered speech service".to_owned(),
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
      by: None,
      alerts: vec![],
    };

    speak_apart(Arc::clone(&context), events.clone(), id, briefing, voice, words);
    taken += 1;
  }

  Ok(taken)
}

// One briefing spoken as its synthesis is, and its end kept and told; a briefing stopped meanwhile keeps the end its
// stop wrote and told.
pub(super) async fn brief(
  context: Arc<Context>,
  events: Events,
  id: i64,
  synthesis_id: i64,
  voice: voices::VoiceRow,
  words: Words,
  stop: CancellationToken,
) {
  if !speak(Arc::clone(&context), events.clone(), synthesis_id, voice, words, stop, HeldBy::Room).await {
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
      if let Err(why) = writing.record(BRIEFING_ENDED, &row).await {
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
    .ok_or_else(|| Refused::not_found(format!("there is no briefing {id}")))
}

/// `GET /briefings`.
pub(super) async fn list_briefings(
  State(served): State<Served>,
  read: Result<Query<BriefingQuery>, QueryRejection>,
) -> Result<Json<Page<Briefing>>, Refused> {
  let query = query_of(read)?;
  let limit = page_size(query.limit)?;
  let items = store::briefings::page(&served.context.db, &query, limit + 1).await?;

  Ok(Json(page(items, limit)))
}

/// `GET /briefings/{briefingId}`.
pub(super) async fn read_briefing(
  State(served): State<Served>,
  Path(id): Path<i64>,
) -> Result<Json<Briefing>, Refused> {
  Ok(Json(briefing_of(&served.context.db, id).await?))
}

/// `POST /briefings/{briefingId}/line`: the line a summary speaks named, or the summary let go without one.
pub(super) async fn name_line(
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
pub(super) async fn stop_briefings(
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
pub(super) async fn briefing_sound(
  State(served): State<Served>,
  Path(id): Path<i64>,
  request: Request,
) -> Result<Response, Refused> {
  let briefing = briefing_of(&served.context.db, id).await?;
  let Some(synthesis_id) = briefing.synthesis_id else {
    return Err(Refused::not_found(format!("briefing {id} has no sound the engine keeps")));
  };
  let kept = sound_path(&served.context, synthesis_id);

  if let Some(growing) = growing(&served.context, synthesis_id) {
    return Ok(growing);
  }

  if briefing.state != SynthesisState::Done {
    return Err(Refused::not_found(format!("briefing {id} has no sound the engine keeps")));
  }

  sound_file(&kept, format!("briefing {id} has no sound"), request).await
}
