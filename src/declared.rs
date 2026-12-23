//! What the unit's own design allows, declared to the account service (`relations.toml`, `docs/boundary-api.md`,
//! 「Who calls」): the unit declares under its own key once it starts, and the whole list replaces what it declared
//! before.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use bmo_chain::{Chain, Designed, identity_key, read_designed};

use crate::attach;
use crate::settings::Settings;

/// The namespace the unit's objects and its key stand under.
pub const NAMESPACE: &str = "voice";

/// The unit's relations, as the file at the repository's root states them.
pub const RELATIONS: &str = include_str!("../relations.toml");

/// How long the account service has to answer one declaration.
const WAIT: Duration = Duration::from_secs(30);
/// How long a declaration the account service did not take waits before it is made again.
pub const PAUSE: Duration = Duration::from_secs(5);

/// The lines of the unit's own `relations.toml`.
pub fn lines() -> Result<Vec<Designed>, String> {
  read_designed(RELATIONS)
}

/// The voice's own key under `data_root`; none where no key stands.
pub fn key(data_root: &Path) -> Option<String> {
  key_of(data_root, NAMESPACE)
}

/// The key of the unit `unit` under `data_root`; none where no key stands.
pub fn key_of(data_root: &Path, unit: &str) -> Option<String> {
  identity_key(data_root, unit).ok()
}

/// The relations declared as soon as the account service answers, asked again after `pause` while it does not. An
/// unread token, a missing key or a refusal is the error.
pub async fn declare(settings: &Settings, pause: Duration) -> Result<(), String> {
  let web = &settings.units.web;
  let token = settings.unit_token(web).map_err(|why| why.to_string())?.unwrap_or_default();
  let key = identity_key(&settings.data_root, NAMESPACE)?;
  let chain = Chain::new(&web.address, &token, NAMESPACE, WAIT).with_road(bmo_app_transport::apply);

  chain.declare_when_answered(&key, &lines()?, pause).await.map_err(|why| why.to_string())
}

// The attachment of a service listening at `listening`, under the same account service the declaration goes to.
async fn attach_to(settings: &Settings, listening: SocketAddr, pause: Duration) -> Result<(), String> {
  let web = &settings.units.web;
  let token = settings.unit_token(web).map_err(|why| why.to_string())?.unwrap_or_default();
  let key = identity_key(&settings.data_root, NAMESPACE)?;

  attach::announce(&web.address, &token, &key, listening, pause).await
}

/// The declaration made beside the serving, and the attachment stated after it: a failure is said once in the
/// journal and the unit serves all the same.
pub async fn keep_declared(settings: Settings, listening: SocketAddr, pause: Duration) {
  if let Err(why) = declare(&settings, pause).await {
    eprintln!("voice-server: the relations were not declared: {why}");
  }
  if let Err(why) = attach_to(&settings, listening, pause).await {
    eprintln!("voice-server: the attachment was not stated: {why}");
  }
}
