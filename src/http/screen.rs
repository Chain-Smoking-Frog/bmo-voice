//! A call a console makes for a person's screen, which names that person in `Owner-Key` and their role in
//! `Owner-Role` (`docs/boundary-api.md`, 「A screen's calls」): the routes a screen may reach, and what of the rooms'
//! briefings the person is told. Briefings are told of the rooms the person reads alone; the event stream, the hearing
//! corrections and a permanent removal's counting and deleting are the administrator's screen's alone.

use axum::http::{HeaderMap, Method, StatusCode};

use super::{Refused, Served};
use crate::events::{
  BRIEFING_CHANGED, BRIEFING_CREATED, BRIEFING_ENDED, BRIEFING_SOUNDING, BRIEFINGS_STOPPED,
};
use crate::units::UnitError;
use crate::wire::Event;

/// The event kinds a screen is told.
const KINDS: [&str; 5] =
  [BRIEFING_CREATED, BRIEFING_SOUNDING, BRIEFING_ENDED, BRIEFING_CHANGED, BRIEFINGS_STOPPED];

/// The person a screen's call is made for.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
  pub account: i64,
  pub administrator: bool,
}

/// The screen a call is made for, none for a call that is no screen's; refused where the screen may not make it.
pub fn screen(method: &Method, path: &str, headers: &HeaderMap) -> Result<Option<Screen>, Refused> {
  let Some(role) = headers.get("owner-role") else {
    return Ok(None);
  };
  let screen = Screen {
    account: crate::callers::owner(headers)?
      .ok_or_else(|| forbidden("a screen's call names its person"))?,
    administrator: role == "administrator",
  };
  let reads = method == Method::GET;
  let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
  let allowed = match segments.as_slice() {
    ["events"] => reads && screen.administrator,
    ["briefings"] | ["briefings", _] | ["briefings", _, "sound"] => reads,
    ["hearing-corrections"] => reads && screen.administrator,
    ["accounts" | "org-units", _] => screen.administrator && method == Method::DELETE,
    ["accounts" | "org-units", _, "removal"] => reads && screen.administrator,
    ["hearing-corrections", _] => {
      screen.administrator && (method == Method::PUT || method == Method::DELETE)
    }
    _ => false,
  };

  if allowed {
    Ok(Some(screen))
  } else {
    Err(forbidden("no screen of this role makes this call"))
  }
}

impl Screen {
  /// Whether the person reads `room`; refused where no receiver is named or it does not answer.
  pub async fn reads(self, served: &Served, room: i64) -> Result<bool, Refused> {
    let Some(receiver) = &served.context.units.receiver else {
      return Err(unchecked("this service names no receiver"));
    };

    receiver
      .reads(self.account, room)
      .await
      .map_err(|why: UnitError| unchecked(&why.to_string()))
  }

  /// Whether the screen is told of `event`: a briefing kind, of a room the person reads, or of no one room. A room
  /// that cannot be judged tells nothing.
  pub async fn told(self, served: &Served, event: &Event) -> bool {
    if !KINDS.contains(&event.kind.as_str()) {
      return false;
    }

    match event.data.get("chatId") {
      Some(room) if !room.is_null() => match room.as_i64() {
        Some(room) => self.reads(served, room).await.unwrap_or(false),
        None => false,
      },
      _ => event.kind == BRIEFINGS_STOPPED,
    }
  }
}

fn forbidden(why: &str) -> Refused {
  Refused::new(StatusCode::FORBIDDEN, "forbidden", why)
}

fn unchecked(why: &str) -> Refused {
  Refused::new(StatusCode::BAD_GATEWAY, "access-unchecked", why)
}
