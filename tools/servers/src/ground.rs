//! Where one call may write on this machine (docs/boundary-api.md, 「The hosted tool」).
//!
//! A call writes the sound it is given inside the folders that are its caller's own and nowhere else: every
//! path it names is opened beneath one of the folders the receiver answers for it, following nothing outward,
//! and where it names no path the sound stands in the outbox of the room the run answers, which is where a
//! room's files wait to be sent. No hand keeps the machine whole by an identity or a marker of its own: the
//! folders that are the caller's own are the ones the receiver answers for the account the call acts as, and
//! a call whose ground cannot be read is refused rather than let reach every path.
//!
//! The opening itself is the base library's, the one every unit taking a caller's path stands on. Held here
//! is only the reading of whom a call acts as, the ask of whose folders those are, and the choice of where
//! this tool's own sound stands.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bmo_voice::declared;
use serde_json::Value;

/// The run variable naming the room the run answers.
const CHAT_VARIABLE: &str = "BMO_RUN_CHAT";

/// The run variable naming the agent whose run the call is.
const AGENT_VARIABLE: &str = "BMO_RUN_AGENT";

/// Where a placed tool finds the receiver: its address and the token it takes, named by the environment the
/// call is handed or by this file under the data root (the receiver's `docs/chat-mcp.md`, 「How a call
/// runs」).
const RECEIVER_FILE: &str = "env/receiver.env";
const RECEIVER_ADDRESS: &str = "RECEIVER_ADDRESS";
const RECEIVER_TOKEN: &str = "RECEIVER_TOKEN";

/// The folder under the data root holding one folder a room's files that are not sent yet, each named by
/// the room's number (the receiver's `docs/store.md`, 「The data root's folders」).
const OUTBOX: &str = "outbox";

/// The folder under the data root holding every agent's own work folder, each under the agent's name, and
/// the folder inside it a run works in where it names none (agency's `docs/agent-control.md`, 「Asking a
/// worker directly」).
const WORKSPACES: &str = "agent-workspaces";
const SCRATCH: &str = "scratch";

/// The one sentence answering every path the caller's ground does not reach. It says nothing of the file, so
/// a path that stands and one that does not are refused alike, and so is a path running out through a link.
const OUTSIDE: &str = "path-outside: the path is not one of the caller's own";

/// One call's standing on this machine: the folders that are the caller's own, and where an unnamed sound of
/// its own stands among them.
pub struct Ground {
  /// The folders the receiver answered for the account the call acts as. No folder is required to stand yet:
  /// an answered folder says where the caller's work may be, and the opening of a path decides by walking
  /// beneath it.
  folders: Vec<PathBuf>,
  /// Where a sound with no path named stands, and one of those folders itself.
  products: PathBuf,
}

impl Ground {
  /// The standing of a call that reaches these folders and nothing else. `products` is where a sound of its
  /// own with no path named stands, and is held to be one of those folders itself: where the folders the
  /// receiver answered and the folder this tool writes into no longer name the same place, the call is refused
  /// rather than laying a sound no room can be sent.
  pub fn own(folders: Vec<PathBuf>, products: PathBuf) -> Result<Self, String> {
    if !folders.iter().any(|folder| folder == &products) {
      return Err(format!(
        "ground-unknown: the folder a sound would stand in, {}, is none of the caller's own folders",
        products.display()
      ));
    }

    Ok(Self { folders, products })
  }

  /// The standing of the call the session record stands for, read afresh for every call.
  ///
  /// No hand keeps the machine whole by an identity or a marker of its own. The folders that are the caller's
  /// own are the ones the receiver answers for the account the call acts as: a hand naming a run's agent is
  /// answered for that agent, and a hand naming none is answered for no supervisor, the account the receiver
  /// stands the deployment's own hand under. A hand naming an account but no agent has no supervisor the
  /// receiver can answer a ground for, and is refused. Nothing is opened and nothing is written before that
  /// answer has been read, and a call whose ground cannot be read is refused rather than let reach every path.
  pub async fn of(session: &Value, settings: &Path) -> Result<Self, String> {
    Self::within(session, settings, |name| std::env::var(name).ok()).await
  }

  /// [`Ground::of`], the run's variables read through `environment` before the session record's own.
  pub async fn within(
    session: &Value,
    settings: &Path,
    environment: impl Fn(&str) -> Option<String>,
  ) -> Result<Self, String> {
    let data_root = data_root_of(settings)?;
    let agent = variable(&environment, session, AGENT_VARIABLE);

    // A hand naming an account but no run's agent has no supervisor the receiver can answer a ground for.
    if agent.is_none() && account_of(session).is_some() {
      return Err(format!(
        "ground-unknown: the call acts for account {} but names no run's agent, so whose folders are its own \
         cannot be read",
        account_of(session).unwrap_or_default()
      ));
    }

    let (address, token) = receiver(&data_root).ok_or_else(|| {
      format!(
        "ground-unknown: the receiver is named nowhere this call reads, so whose folders are the caller's \
         own cannot be read; it stands in {RECEIVER_FILE} under the data root"
      )
    })?;

    let key = declared::key_of(&data_root, "agency");
    let answered = acting_account(&address, key.as_deref(), &token, agent.as_deref()).await?;

    let folders: Vec<PathBuf> = answered
      .get("folders")
      .and_then(Value::as_array)
      .map(|held| held.iter().filter_map(Value::as_str).map(PathBuf::from).collect())
      .unwrap_or_default();

    if folders.is_empty() {
      return Err(
        "ground-unknown: the receiver answered no folder of the caller's own, so the sound is refused rather \
         than reaching every path"
          .to_string(),
      );
    }

    let products = products(
      &data_root,
      agent.as_deref(),
      variable(&environment, session, CHAT_VARIABLE).as_deref(),
    )
    .ok_or_else(|| {
      "ground-unknown: the call names no room and no run's agent, so no folder of its own holds its sound"
        .to_owned()
    })?;

    Self::own(folders, products)
  }

  /// The base library's opening of these folders: the one opening every unit taking a caller's path stands on,
  /// which walks every path beneath them and follows nothing outward.
  fn opening(&self) -> bmo_app_transport::Ground {
    bmo_app_transport::Ground::Own(self.folders.clone())
  }

  /// Where the sound of `name` stands: the path the call named, or, where it named none, a place inside the
  /// folders that are the caller's own.
  pub fn target(&self, named: Option<&str>, name: &str) -> PathBuf {
    if let Some(path) = named.map(str::trim).filter(|path| !path.is_empty()) {
      return PathBuf::from(path);
    }

    self.products.join(name)
  }

  /// `bytes` written at `target` whole or not at all, inside the caller's own ground and never beyond it:
  /// the folder it names is made where it does not stand, the sound is laid in a part file beside the
  /// target, and that part is moved over it, so a failure leaves any file already there as it stood. Both
  /// the part and the target are names of one folder, and no step of the walk out of the ground is taken.
  pub fn write(&self, target: &Path, bytes: &[u8]) -> Result<(), String> {
    let said = format!("{} was not written", target.display());
    let parent = target
      .parent()
      .filter(|parent| !parent.as_os_str().is_empty())
      .ok_or_else(|| format!("{} names no folder to write in", target.display()))?;
    let name = target.file_name().ok_or_else(|| format!("{} names no file", target.display()))?;

    self.hold(parent).map_err(|why| refusing(&why, &said))?;

    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_nanos()).unwrap_or(0);
    let beside = parent.join(format!(".{}.part-{}-{stamp}", name.to_string_lossy(), std::process::id()));
    let written =
      self
        .opening()
        .open_write(&beside)
        .map_err(|why| refusing(&why, &said))
        .and_then(|mut part| {
          part.write_all(bytes).map_err(|why| refusing(&why, &said))?;
          part.flush().map_err(|why| refusing(&why, &said))
        });

    if let Err(why) = written {
      let _ = std::fs::remove_file(&beside);
      return Err(why);
    }

    std::fs::rename(&beside, target).map_err(|why| {
      let _ = std::fs::remove_file(&beside);
      refusing(&why, &said)
    })
  }

  /// Makes the folder a sound is laid in. A folder the receiver answered for this caller is made by this tool
  /// at once, by that answer alone: it names where the caller's work may stand and says nothing of whether
  /// it stands yet. Any other folder is made by the opening, so no step of it is taken outside the ground,
  /// and a folder the ground does not reach is refused.
  fn hold(&self, folder: &Path) -> Result<(), std::io::Error> {
    if self.folders.iter().any(|answered| answered == folder) {
      return std::fs::create_dir_all(folder);
    }

    self.opening().create_dir_all(folder)
  }
}

/// The runtime data root the voice's own settings name: where the receiver's env file, the rooms' outboxes
/// and every agent's work folder stand.
fn data_root_of(settings: &Path) -> Result<PathBuf, String> {
  bmo_voice::settings::Settings::read(settings)
    .map(|held| held.data_root)
    .map_err(|why| format!("the voice's settings do not read: {why}"))
}

/// The account the session record acts for, as the tool host hands it: a decimal number above zero, and none
/// where the record names none or names one that is no number.
fn account_of(session: &Value) -> Option<String> {
  session
    .get("ownerAccount")
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|account| !account.is_empty())
    .map(str::to_owned)
    .filter(|account| account.parse::<u64>().is_ok_and(|number| number > 0))
}

/// Where a sound of a call that reaches its own ground stands: the room the run answers takes it in its
/// outbox, which is where a room's own files wait to be sent; with no room, the agent's own work folder
/// holds it. A hand naming neither a room nor a run's agent has no folder of its own to take one, and the
/// call is refused rather than laying its sound somewhere no room can be sent.
fn products(data_root: &Path, agent: Option<&str>, room: Option<&str>) -> Option<PathBuf> {
  if let Some(room) = room.and_then(|room| room.parse::<i64>().ok()) {
    return Some(data_root.join(OUTBOX).join(room.to_string()));
  }

  let agent = agent?;
  Some(data_root.join(WORKSPACES).join(agent).join(SCRATCH))
}

/// One variable of the run the call is made in: the environment the host hands the call names it, else the
/// record's own variables do.
fn variable(environment: impl Fn(&str) -> Option<String>, session: &Value, name: &str) -> Option<String> {
  environment(name)
    .or_else(|| {
      session
        .get("variables")
        .and_then(|variables| variables.get(name))
        .and_then(Value::as_str)
        .map(str::to_owned)
    })
    .map(|value| value.trim().to_owned())
    .filter(|value| !value.is_empty())
}

/// The receiver's boundary, as a placed tool finds it: the environment names it, else the data root's env
/// file does, which the receiver writes as it is deployed.
fn receiver(data_root: &Path) -> Option<(String, String)> {
  let kept = env_file(&data_root.join(RECEIVER_FILE));
  let named = |name: &str| {
    std::env::var(name)
      .ok()
      .or_else(|| kept.get(name).cloned())
      .map(|value| value.trim().to_owned())
      .filter(|value| !value.is_empty())
  };

  Some((named(RECEIVER_ADDRESS)?, named(RECEIVER_TOKEN)?))
}

/// The values of a `KEY=value` file, each line's key taken before its first `=` and its value after it as it
/// stands: a value holding a `#`, a quote or a `$` is a token, not a directive, so no dotenv reading is put
/// over it. A file that does not stand names nothing.
fn env_file(path: &Path) -> BTreeMap<String, String> {
  let Ok(text) = std::fs::read_to_string(path) else {
    return BTreeMap::new();
  };

  text
    .lines()
    .filter_map(|line| line.split_once('='))
    .map(|(key, value)| (key.trim().to_owned(), value.trim_end_matches('\r').to_owned()))
    .filter(|(key, _)| !key.is_empty())
    .collect()
}

/// The receiver's answer for one hand: whose account it acts as and which folders are that account's own, on
/// the road the transport gives the unit's address. A hand naming a run's agent is answered for that agent;
/// a hand naming none is answered for no supervisor, the account the receiver stands the deployment's own
/// hand under. Nothing of the answer is read but the folders: no field of it opens a path of its own. The call
/// is made under `key` first, and with `token` where the receiver refuses the key.
async fn acting_account(
  address: &str,
  key: Option<&str>,
  token: &str,
  agent: Option<&str>,
) -> Result<Value, String> {
  let client = bmo_app_transport::client(address)
    .map_err(|why| format!("ground-unknown: the road to the receiver does not build: {why}"))?;
  let asked = match agent {
    Some(name) => format!("{address}/acting-account?supervisor={}", url_escape(name)),
    None => format!("{address}/acting-account"),
  };
  let ask = async |bearer: &str| {
    client
      .get(&asked)
      .bearer_auth(bearer)
      .send()
      .await
      .map_err(|why| format!("ground-unknown: the receiver did not answer: {why}"))
  };
  let mut answer = ask(key.unwrap_or(token)).await?;

  if key.is_some() && matches!(answer.status().as_u16(), 401 | 403) {
    eprintln!("voice: the receiver refused the unit's key; asked with its token");
    answer = ask(token).await?;
  }

  let status = answer.status();
  let answered: Value = answer
    .json()
    .await
    .map_err(|why| format!("ground-unknown: the receiver answered no answer that reads: {why}"))?;

  if status.is_success() {
    return Ok(answered);
  }

  let reason = answered
    .get("error")
    .and_then(Value::as_str)
    .unwrap_or_else(|| answered.as_str().unwrap_or("no sentence"));

  Err(format!("ground-unknown: the receiver answered {status}: {reason}"))
}

/// The supervisor's name as one segment of a query's value.
fn url_escape(name: &str) -> String {
  let mut out = String::with_capacity(name.len());

  for byte in name.bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
      other => out.push_str(&format!("%{other:02X}")),
    }
  }

  out
}

/// Why a writing failed, in the one sentence that tells nothing of the file where the caller's ground does
/// not reach it, and this tool's own reason where it reaches it and the file would not take the bytes.
fn refusing(why: &std::io::Error, said: &str) -> String {
  if why.kind() == std::io::ErrorKind::PermissionDenied {
    return OUTSIDE.to_owned();
  }

  format!("{said}: {why}")
}
