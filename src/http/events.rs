//! `GET /events`: the stream of what changed, or a page of it.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event as Sent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use futures_util::stream::{self, StreamExt};
use tokio::sync::broadcast;

use super::screen::Screen;
use super::{Refused, Served, page, page_size, query_of};
use crate::wire::{Event, EventQuery};

/// How often an idle event stream says it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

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

/// `GET /events`: the stream, or a page of it to a reader asking for JSON.
pub(super) async fn events(
  State(served): State<Served>,
  read: Result<Query<EventQuery>, QueryRejection>,
  screen: Option<Extension<Screen>>,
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
    let items = served.events.since(after, Some(&kinds), Some(limit)).await?;
    let mut answered = page(items, limit);

    if let Some(Extension(screen)) = screen {
      let mut told = Vec::new();

      for event in answered.items {
        if screen.told(&served, &event).await {
          told.push(event);
        }
      }

      answered.items = told;
    }

    return Ok(Json(answered).into_response());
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
  // Each frame is judged as it is sent, so a room the person has left since the stream opened tells no more.
  let screen = screen.map(|Extension(screen)| screen);
  let told = stream::iter(kept).chain(live).filter(move |event| {
    let (served, event) = (served.clone(), event.clone());

    async move {
      match screen {
        Some(screen) => screen.told(&served, &event).await,
        None => true,
      }
    }
  });
  let sent = told.map(|event| {
    let data = serde_json::to_string(&event).unwrap_or_default();

    Ok::<_, Infallible>(Sent::default().id(event.id.to_string()).event(event.kind).data(data))
  });
  let mut response = Sse::new(sent).keep_alive(KeepAlive::new().interval(KEEP_ALIVE)).into_response();

  response
    .headers_mut()
    .insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-cache"));

  Ok(response)
}
