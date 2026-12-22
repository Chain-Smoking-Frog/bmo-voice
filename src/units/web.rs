//! bmo-web, the account service: a name and a password checked by signing in with them (its `docs/boundary.md`,
//! 「sumida's own routes」), the session the sign-in answered let go at once; and the relations (its
//! `docs/accounts.md`, 「Relations」): whether a unit's key holds one, and who is a `member` of a speech service.

use reqwest::Method;
use reqwest::header::{COOKIE, SET_COOKIE};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Caller, UnitError};

/// The cookie the web unit's session is carried by.
const SESSION_COOKIE: &str = "bmo.sid";

/// What `POST /callers/check` answers, of what the voice reads.
#[derive(Deserialize)]
struct Verdict {
  holds: bool,
}

/// The relation a platform speech service is used by.
const MEMBER: &str = "member";

#[derive(Deserialize)]
struct Allowed {
  allowed: bool,
}

#[derive(Deserialize)]
struct Subjects {
  subjects: Vec<String>,
}

/// The objects of one kind a subject holds a relation on: every one of the kind, or those named.
#[derive(Debug, Deserialize)]
pub struct Held {
  pub every: bool,
  pub objects: Vec<String>,
}

/// The web unit.
#[derive(Clone, Debug)]
pub struct Web {
  caller: Caller,
}

impl Web {
  pub fn new(caller: Caller) -> Self {
    Self { caller }
  }

  /// Whether the unit behind `key` holds `relation` on `object`; a key the service does not know holds nothing.
  pub async fn caller_holds(&self, key: &str, relation: &str, object: &str) -> Result<bool, UnitError> {
    let body = json!({ "key": key, "relation": relation, "object": object });

    self
      .read::<Verdict>(Method::POST, &["callers", "check"], &body)
      .await
      .map(|verdict| verdict.holds)
  }

  /// Whether `subject` holds `member` on `object`.
  pub async fn is_member(&self, subject: &str, object: &str) -> Result<bool, UnitError> {
    let body = json!({ "subject": subject, "relation": MEMBER, "object": object });

    self
      .read::<Allowed>(Method::POST, &["relations", "check"], &body)
      .await
      .map(|answer| answer.allowed)
  }

  /// The subjects holding `member` on `object`.
  pub async fn members(&self, object: &str) -> Result<Vec<String>, UnitError> {
    let body = json!({ "relation": MEMBER, "object": object });

    self
      .read::<Subjects>(Method::POST, &["relations", "subjects"], &body)
      .await
      .map(|answer| answer.subjects)
  }

  /// The objects of `kind` that `subject` holds `member` on.
  pub async fn member_of(&self, subject: &str, kind: &str) -> Result<Held, UnitError> {
    let body = json!({ "subject": subject, "relation": MEMBER, "kind": kind });

    self.read(Method::POST, &["relations", "objects"], &body).await
  }

  /// `subject` made a `member` of `object`.
  pub async fn add_member(&self, subject: &str, object: &str) -> Result<(), UnitError> {
    self.write(Method::PUT, subject, object).await
  }

  /// `subject` no longer a `member` of `object`.
  pub async fn remove_member(&self, subject: &str, object: &str) -> Result<(), UnitError> {
    self.write(Method::DELETE, subject, object).await
  }

  async fn write(&self, method: Method, subject: &str, object: &str) -> Result<(), UnitError> {
    let body = json!({ "subject": subject, "relation": MEMBER, "object": object });
    let request = self.caller.request(method, &["relations"]).json(&body);

    self.caller.send_beside(request).await.map(drop)
  }

  async fn read<T: DeserializeOwned>(
    &self,
    method: Method,
    path: &[&str],
    body: &Value,
  ) -> Result<T, UnitError> {
    let request = self.caller.request(method, path).json(body);
    let answer = self.caller.send_beside(request).await?;

    answer.json::<T>().await.map_err(|why| UnitError::Unreached {
      unit: "web",
      why: why.to_string(),
    })
  }

  /// Whether the account service takes a name and a password: a sign-in it answers is a yes, and the session it
  /// opened is signed out again; a 401 is a no.
  pub async fn signs_in(&self, name: &str, password: &str) -> Result<bool, UnitError> {
    let request = self
      .caller
      .request(Method::POST, &["sumida", "auth", "session"])
      .json(&json!({ "username": name, "password": password }));
    // The sign-in judges the name and the password it carries, so a refusal is never the caller's.
    let answer = match self.caller.send_tokened(request).await {
      Ok(answer) => answer,
      Err(UnitError::Refused { status: 401, .. }) => return Ok(false),
      Err(why) => return Err(why),
    };
    let session = answer
      .headers()
      .get_all(SET_COOKIE)
      .iter()
      .filter_map(|value| value.to_str().ok())
      .filter_map(|value| cookie::Cookie::parse(value.to_owned()).ok())
      .find(|cookie| cookie.name() == SESSION_COOKIE);

    if let Some(session) = session {
      let request = self
        .caller
        .request(Method::DELETE, &["sumida", "auth", "session"])
        .header(COOKIE, format!("{SESSION_COOKIE}={}", session.value()));

      // A session that would not go ends on its own; the sign-in stands either way.
      let _ = self.caller.send_tokened(request).await;
    }

    Ok(true)
  }
}
