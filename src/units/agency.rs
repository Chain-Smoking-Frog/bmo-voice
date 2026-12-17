//! Agency, as its `docs/api.md` states it (「slots, reservations and places」, 「sessions」): a slot of its
//! co-worker pool asked under a role, let in and given back, everything an owner holds given back at once, and the
//! role's session started on it with its sends. No call carries a clock of its own: an admission is asked again
//! while the pool holds the request back and says what for, and how long a line may stand there is the
//! derivation's pacing to say; a send runs for as long as agency takes.

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Caller, UnitError};

/// Agency.
#[derive(Clone, Debug)]
pub struct Agency {
  caller: Caller,
}

/// A slot asked of the co-worker pool for the supervisor `asked_by` names, opaque to the engine, or for none: on the
/// road its role's order picks, or on the provider and model named together.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotAsk {
  pub request_key: String,
  pub owner: String,
  pub role: String,
  pub source: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub asked_by: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub provider: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
}

/// A slot request as agency answers it, of what the engine reads: its token, its state, and who gave it back and
/// why where it was given back. The road it is let in on is the session's to take.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Slot {
  pub token: String,
  pub state: String,
  pub ended_by: Option<String>,
  pub outcome: Option<String>,
  /// What the pool holds the request back for, in its own words, where it has any.
  pub held_for: Option<String>,
}

impl Slot {
  /// Whether the pool has let it in.
  pub fn admitted(&self) -> bool {
    self.state == "active"
  }

  /// Whether it was given back before it was let in.
  pub fn ended(&self) -> bool {
    matches!(self.state.as_str(), "released" | "cancelled")
  }
}

/// What a send came to once it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
  /// What it wrote.
  Wrote(String),
  /// It wrote nothing and did not end answered: its outcome, and agency's reason where it gave one.
  Ended {
    outcome: String,
    reason: Option<String>,
  },
}

impl std::fmt::Display for Sent {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Wrote(written) => formatter.write_str(written),
      Self::Ended {
        outcome,
        reason: Some(reason),
      } => write!(formatter, "the send ended {outcome} with no answer: {reason}"),
      Self::Ended {
        outcome,
        reason: None,
      } => write!(formatter, "the send ended {outcome} with no answer"),
    }
  }
}

/// An admission's answer: the request where it is let in, and the request's state with who gave it back and why.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Admission {
  #[serde(default)]
  request: Option<Slot>,
  #[serde(default)]
  state: String,
  #[serde(default)]
  ended_by: Option<String>,
  #[serde(default)]
  outcome: Option<String>,
}

/// The body that asks for a send into a session (docs/api.md, 「Sessions」): its prompt, the session it starts from,
/// and what it names of the agent it goes to.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAsk {
  pub prompt: String,
  pub resume: ResumeAsk,
  pub name: String,
  pub title: String,
  /// The room the send belongs to; the derivation stands under no room.
  pub chat: i64,
  pub hears_words: bool,
  pub variables: Value,
}

/// How a send resumes a session: `fresh` starts a new one.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeAsk {
  pub kind: String,
}

/// A send's end as agency answers it (docs/api.md, 「Sessions」, a send's end): what it wrote, how it ended and why.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendEnd {
  pub outcome: Option<String>,
  pub answer: Option<String>,
  pub reason: Option<String>,
}

/// What an owner's release gave back.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Released {
  pub cancelled: i64,
  pub released: i64,
  pub reservations: i64,
  pub sessions_ended: Vec<String>,
}

#[derive(Deserialize)]
struct Started {
  id: String,
}

impl Agency {
  pub fn new(caller: Caller) -> Self {
    Self { caller }
  }

  /// A slot asked, answered as it stands.
  pub async fn ask_slot(&self, ask: &SlotAsk) -> Result<Slot, UnitError> {
    let request = self.caller.request(Method::POST, &["slot-requests"]).json(ask);

    self.caller.json(request).await
  }

  /// A slot asked for its admission: the slot the pool let in, else the slot in the state the answer names, with
  /// who gave it back and why where it was given back.
  pub async fn admit(&self, token: &str) -> Result<Slot, UnitError> {
    let request = self.caller.request(Method::PATCH, &["slot-requests", token]).json(&json!({}));
    let answered: Admission = self.caller.json(request).await?;

    Ok(match answered.request {
      Some(request) => request,
      None => Slot {
        token: token.to_owned(),
        state: answered.state,
        ended_by: answered.ended_by,
        outcome: answered.outcome,
        held_for: None,
      },
    })
  }

  /// The request as the pool holds it, read by its token: its state and what it is held back for, which an
  /// admission never answers.
  pub async fn held(&self, token: &str) -> Result<Slot, UnitError> {
    let request = self.caller.request(Method::GET, &["slot-requests", token]);

    self.caller.json(request).await
  }

  /// Everything an owner holds given back: each slot it asked, waiting or let in, and each session agency bound
  /// one of them to, ended.
  pub async fn release_owner(&self, owner: &str) -> Result<Released, UnitError> {
    let request = self.caller.request(Method::DELETE, &["slot-requests"]).query(&[("owner", owner)]);

    self.caller.json(request).await
  }

  /// A slot given back with what its work came to, cancelled where no send ran on it.
  pub async fn give_back(&self, token: &str, outcome: &str, cancel: bool) -> Result<(), UnitError> {
    let mut change = json!({ "state": "finished", "outcome": outcome });

    if cancel {
      change["cancel"] = json!(true);
    }

    let request = self.caller.request(Method::PATCH, &["slot-requests", token]).json(&change);

    self.caller.send(request).await.map(|_| ())
  }

  /// A role's session started on a slot: its id.
  pub async fn start_session(&self, start: &Value) -> Result<String, UnitError> {
    let request = self.caller.request(Method::POST, &["sessions"]).json(start);
    let started: Started = self.caller.json(request).await?;

    Ok(started.id)
  }

  /// One send sent into a session, answered once it ends: what it wrote, or, where it wrote nothing and did not end
  /// answered, how it ended.
  pub async fn send(&self, session: &str, ask: &SendAsk) -> Result<Sent, UnitError> {
    let request = self.caller.request(Method::POST, &["sessions", session, "messages"]).json(ask);
    let sent: SendEnd = self.caller.json(request).await?;
    let written = sent.answer.unwrap_or_default();

    match sent.outcome.as_deref().filter(|outcome| *outcome != "answered") {
      Some(outcome) if written.trim().is_empty() => Ok(Sent::Ended {
        outcome: outcome.to_owned(),
        reason: sent
          .reason
          .as_deref()
          .map(str::trim)
          .filter(|reason| !reason.is_empty())
          .map(str::to_owned),
      }),
      _ => Ok(Sent::Wrote(written)),
    }
  }

  /// A session ended: true where it is gone, false where a send of it still runs.
  pub async fn end_session(&self, session: &str) -> Result<bool, UnitError> {
    let request = self.caller.request(Method::DELETE, &["sessions", session]);

    match self.caller.send(request).await {
      Ok(_) | Err(UnitError::Refused { status: 404, .. }) => Ok(true),
      Err(UnitError::Refused { status: 409, .. }) => Ok(false),
      Err(why) => Err(why),
    }
  }
}
