//! bmo-receiver, the rooms (`docs/boundary-api.md`, 「What the voice calls」): which rooms an account may read,
//! asked so a person's screen is told only of what they may hear.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Method;
use serde::Deserialize;

use super::{Caller, UnitError};

/// How long an answer about a person's rooms stands before it is asked again.
const KEPT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct Rooms {
  rooms: Vec<i64>,
}

/// Whose private room a room is, of what `GET /rooms/{roomId}` answers.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Privacy {
  private_of: Option<i64>,
  sealed: bool,
}

/// The rooms an account reaches: its console memberships, and those of its linked messenger identities, which the
/// receiver has already held to their privacy.
#[derive(Debug)]
struct Reach {
  member: BTreeSet<i64>,
  linked: BTreeSet<i64>,
}

type Kept<V> = Arc<Mutex<HashMap<i64, (Instant, V)>>>;

/// The receiver.
#[derive(Clone, Debug)]
pub struct Receiver {
  caller: Caller,
  reach: Kept<Arc<Reach>>,
  privacy: Kept<Privacy>,
}

impl Receiver {
  pub fn new(caller: Caller) -> Self {
    Self {
      caller,
      reach: Kept::default(),
      privacy: Kept::default(),
    }
  }

  /// Whether `account` reads `room`: a room of its identities, or a membership that is neither sealed nor another
  /// account's private room. A receiver that does not answer is the error, never a yes.
  pub async fn reads(&self, account: i64, room: i64) -> Result<bool, UnitError> {
    let reach = self.reach(account).await?;

    if reach.linked.contains(&room) {
      return Ok(true);
    }

    if !reach.member.contains(&room) {
      return Ok(false);
    }

    let privacy = self.privacy(room).await?;

    Ok(!privacy.sealed && privacy.private_of.is_none_or(|own| own == account))
  }

  async fn reach(&self, account: i64) -> Result<Arc<Reach>, UnitError> {
    if let Some(reach) = kept(&self.reach, account) {
      return Ok(reach);
    }

    let id = account.to_string();
    let rooms = |list: &'static str| {
      let request = self.caller.request(Method::GET, &["accounts", &id, list]);

      async move { self.caller.json::<Rooms>(request).await }
    };
    let (member, linked) = tokio::join!(rooms("rooms"), rooms("linked-rooms"));
    let reach = Arc::new(Reach {
      member: member?.rooms.into_iter().collect(),
      linked: linked?.rooms.into_iter().collect(),
    });

    keep(&self.reach, account, Arc::clone(&reach));
    Ok(reach)
  }

  async fn privacy(&self, room: i64) -> Result<Privacy, UnitError> {
    if let Some(privacy) = kept(&self.privacy, room) {
      return Ok(privacy);
    }

    let request = self.caller.request(Method::GET, &["rooms", &room.to_string()]);
    let privacy = self.caller.json::<Privacy>(request).await?;

    keep(&self.privacy, room, privacy);
    Ok(privacy)
  }
}

fn kept<V: Clone>(held: &Kept<V>, key: i64) -> Option<V> {
  let held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

  held.get(&key).filter(|(at, _)| at.elapsed() < KEPT).map(|(_, value)| value.clone())
}

fn keep<V>(held: &Kept<V>, key: i64, value: V) {
  let mut held = held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

  held.insert(key, (Instant::now(), value));
}
