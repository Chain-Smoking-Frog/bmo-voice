//! Where one call may write its sound on this machine (docs/boundary-api.md, 「The hosted tool」): the folders
//! the receiver answers for the account a call acts as, where an unnamed sound of that call's stands, and
//! what a path beyond them is refused with.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use voice_servers_tool::Ground;

/// The one sentence every path the caller's ground does not reach is answered with.
const OUTSIDE: &str = "path-outside: the path is not one of the caller's own";

/// The bytes of a sound.
const SOUND: &[u8] = b"OggS a sound";

/// A folder of the test's own under the build's temp folder, whose `data` stands for the data root the
/// voice's settings name, taken away when the test ends.
struct Scratch(PathBuf);

impl Scratch {
  fn new(name: &str) -> Self {
    let root =
      Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("voice-ground-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("data/env")).expect("the data root");
    std::fs::write(root.join("data/env/voice.token"), "a-token\n").expect("the voice token");

    Self(root)
  }

  fn path(&self) -> &Path {
    &self.0
  }

  fn data(&self) -> PathBuf {
    self.0.join("data")
  }

  /// The outbox folder of one room, as this tool names it under a data root.
  fn outbox(&self, room: i64) -> PathBuf {
    self.data().join("outbox").join(room.to_string())
  }

  /// The work folder of one agent, as this tool names it under a data root.
  fn work_folder(&self, agent: &str) -> PathBuf {
    self.data().join("agent-workspaces").join(agent).join("scratch")
  }

  /// Names the receiver where a placed call looks for it, in the data root's own env file.
  fn keeps_receiver(&self, address: &str, token: &str) {
    std::fs::write(
      self.data().join("env/receiver.env"),
      format!("RECEIVER_ADDRESS={address}\nRECEIVER_TOKEN={token}\n# a mark is no part of the value\n"),
    )
    .expect("the receiver's env file");
  }

  /// The voice's settings file, whose data root is this folder's own.
  fn settings(&self) -> PathBuf {
    let settings = self.0.join("settings.toml");

    std::fs::write(
      &settings,
      format!(
        r#"listen = "127.0.0.1:0"
address = "http://[::1]:9"
token_file = "voice.token"
database = "postgres:///unused"
data_root = "{}"

[units.node]
address = "http://[::1]:9"

[units.arbiter]
address = "http://[::1]:9"

[units.web]
address = "http://[::1]:9"
"#,
        self.data().display()
      ),
    )
    .expect("the settings are written");

    settings
  }
}

impl Drop for Scratch {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// What a stand-in receiver was asked, and the bearer it was asked under.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// What the stand-in receiver holds: the answer every call gets, and each call as it came.
struct Stand {
  answer: Value,
  seen: Seen,
}

async fn acting(State(stand): State<Arc<Stand>>, uri: Uri, headers: HeaderMap) -> impl IntoResponse {
  let bearer = headers
    .get("authorization")
    .and_then(|one| one.to_str().ok())
    .unwrap_or_default()
    .to_owned();
  // A key the test names as refused is turned away as the receiver turns away one it does not allow.
  let refused = bearer == "Bearer key-refused";

  stand.seen.lock().unwrap().push((
    format!("{}{}", uri.path(), uri.query().map_or_else(String::new, |query| format!("?{query}"))),
    bearer,
  ));

  let status = if refused { StatusCode::UNAUTHORIZED } else { StatusCode::OK };

  (status, Json(stand.answer.clone()))
}

/// A receiver standing in on the loopback: every call answers `answer` and is kept.
async fn receiver(answer: Value) -> (Seen, String) {
  let seen: Seen = Arc::default();
  let app = Router::new().route("/acting-account", get(acting)).with_state(Arc::new(Stand {
    answer,
    seen: seen.clone(),
  }));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let at = listener.local_addr().unwrap().to_string();

  tokio::spawn(async move { axum::serve(listener, app).await });

  (seen, format!("http://{at}"))
}

/// An address nothing answers on.
fn unanswered() -> String {
  let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
  let at = held.local_addr().unwrap().to_string();
  drop(held);

  format!("http://{at}")
}

/// The session record of a run: an account where one is acted for, the agent the run is, the room it
/// answers where it answers one, and the job mark where a job runs it.
fn record(account: Option<&str>, agent: Option<&str>, room: Option<i64>, job: bool) -> Value {
  let mut variables = serde_json::Map::new();

  if let Some(agent) = agent {
    variables.insert("BMO_RUN_AGENT".to_owned(), json!(agent));
  }
  if let Some(room) = room {
    variables.insert("BMO_RUN_CHAT".to_owned(), json!(room.to_string()));
  }
  if job {
    variables.insert("BMO_TASK_LOCKED".to_owned(), json!("1"));
  }

  let mut held = json!({ "variables": Value::Object(variables) });

  if let Some(account) = account {
    held["ownerAccount"] = json!(account);
  }

  held
}

/// The standing of one call, as the entry reads it.
async fn read_of(record: &Value, scratch: &Scratch) -> Result<Ground, String> {
  // No variable of the process running the tests stands in for the record's.
  Ground::within(record, &scratch.settings(), |_| None).await
}

/// A sound written where the caller's own ground reaches is whole, the folders it names are made, and a file
/// already there is replaced whole.
#[test]
fn a_sound_inside_the_ground_is_written_and_replaced() {
  let scratch = Scratch::new("inside");
  let own = scratch.path().to_path_buf();
  let ground = Ground::own(vec![own.clone()], own.clone()).expect("a ground of one folder");
  let deep = own.join("lines").join("one.ogg");

  ground.write(&deep, SOUND).expect("the sound is written");
  assert_eq!(std::fs::read(&deep).expect("the written sound"), SOUND);

  ground.write(&deep, b"OggS another sound").expect("the file is replaced");
  assert_eq!(std::fs::read(&deep).expect("the replaced sound"), b"OggS another sound");

  let left: Vec<_> = std::fs::read_dir(own.join("lines"))
    .unwrap()
    .map(|entry| entry.unwrap().file_name())
    .collect();

  assert_eq!(left, [std::ffi::OsString::from("one.ogg")], "no part file is left behind");
}

/// Every path beyond the caller's own ground is refused with one sentence, whether the file stands or not,
/// and nothing is made for it.
#[test]
fn a_path_beyond_the_ground_is_refused_saying_nothing_of_the_file() {
  let scratch = Scratch::new("beyond");
  let own = scratch.path().join("own");
  std::fs::create_dir_all(&own).expect("the caller's folder");
  let held = scratch.path().join("held.ogg");
  std::fs::write(&held, SOUND).expect("a sound outside the ground");
  let ground = Ground::own(vec![own.clone()], own).expect("a ground of one folder");

  let standing = held.with_extension("absent");
  let missing = ground.write(&standing, SOUND).expect_err("a path outside is refused");
  let present = ground.write(&held, SOUND).expect_err("so is a standing one");

  assert_eq!(missing, OUTSIDE, "{missing}");
  assert_eq!(present, missing, "a file that stands is refused in the same words as one that does not");
  assert!(!standing.exists(), "a refused path leaves nothing behind");
}

/// Nothing leads a caller out of its own ground: not a link laid inside it, not a step up out of it, and no
/// folder made on the way.
#[test]
fn no_way_out_of_the_ground_is_written() {
  let scratch = Scratch::new("ways-out");
  let own = scratch.path().join("own");
  std::fs::create_dir_all(&own).expect("the caller's folder");
  let held = scratch.path().join("held.ogg");
  std::fs::write(&held, b"OggS another sound").expect("a sound outside the ground");
  let link = own.join("looks-inside.ogg");
  std::os::unix::fs::symlink(&held, &link).expect("a link into the ground");
  let ground = Ground::own(vec![own.clone()], own.clone()).expect("a ground of one folder");

  for way in [
    own.join("..").join("climbed.ogg"),
    own.join("..").join("..").join("escaped.ogg"),
    held.clone(),
  ] {
    assert_eq!(
      ground.write(&way, SOUND).expect_err(&format!("{} writes", way.display())),
      OUTSIDE,
      "{}",
      way.display()
    );
  }

  // A link laid inside the ground is no way out either: the sound takes the name itself, for a move never
  // follows the name it moves over, and the file the link pointed at stays as it stood.
  ground.write(&link, SOUND).expect("the link is written over");
  assert!(!link.is_symlink(), "the name inside the ground holds the sound now");
  assert_eq!(std::fs::read(&link).expect("the written sound"), SOUND);
  assert_eq!(
    std::fs::read(&held).expect("the outside sound"),
    b"OggS another sound",
    "nothing was written through the link"
  );
  assert!(!scratch.path().join("climbed.ogg").exists(), "nothing is made beside the ground");
}

/// A folder the answered ground does not hold is nowhere to lay a sound: the call is refused, and the folder
/// is never made.
#[test]
fn a_product_folder_the_ground_holds_not_refuses_the_call() {
  let scratch = Scratch::new("no-product");
  let unheld = scratch.outbox(-1);
  let outcome = Ground::own(vec![scratch.path().join("own")], unheld.clone());

  assert!(
    matches!(&outcome, Err(why) if why.starts_with("ground-unknown:")),
    "a folder outside the answer is refused"
  );
  assert!(!unheld.exists(), "nothing is made for a call that was refused");
}

/// An account's run takes its unnamed sound in the outbox of the room it answers, which is where that
/// room's own files wait to be sent, and the receiver is asked once, under its token.
#[tokio::test]
async fn an_unnamed_sound_stands_in_the_outbox_of_the_room_the_run_answers() {
  let scratch = Scratch::new("outbox");
  let (seen, at) = receiver(json!({
    "supervisor": "agent-a",
    "account": 7,
    "folders": [scratch.path().join("home"), scratch.outbox(-5), scratch.work_folder("agent-a")]
  }))
  .await;
  scratch.keeps_receiver(&at, "stand-in-token");

  let ground = read_of(&record(Some("7"), Some("agent-a"), Some(-5), false), &scratch)
    .await
    .expect("the ground reads");

  assert_eq!(ground.target(None, "generated-7.ogg"), scratch.outbox(-5).join("generated-7.ogg"));
  assert_eq!(
    ground.target(Some("/srv/named.ogg"), "generated-7.ogg"),
    PathBuf::from("/srv/named.ogg"),
    "a path the caller named is taken where it was named"
  );
  ground.write(&ground.target(None, "generated-7.ogg"), SOUND).expect("the sound is laid");
  assert_eq!(
    std::fs::read(scratch.outbox(-5).join("generated-7.ogg")).expect("the laid sound"),
    SOUND,
    "an answered folder that did not stand yet is made"
  );
  assert_eq!(
    seen.lock().unwrap().clone(),
    vec![("/acting-account?supervisor=agent-a".to_owned(), "Bearer stand-in-token".to_owned())],
    "the receiver is asked whose account the run acts as"
  );
}

/// A run answering no room lays its unnamed sound in the agent's own work folder.
#[tokio::test]
async fn an_unnamed_sound_of_a_run_with_no_room_stands_in_the_work_folder() {
  let scratch = Scratch::new("work-folder");
  let (_seen, at) = receiver(json!({
    "supervisor": "agent-a",
    "account": 7,
    "folders": [scratch.path().join("home"), scratch.work_folder("agent-a")]
  }))
  .await;
  scratch.keeps_receiver(&at, "stand-in-token");

  let ground = read_of(&record(Some("7"), Some("agent-a"), None, false), &scratch)
    .await
    .expect("the ground reads");

  assert_eq!(
    ground.target(None, "generated-7.ogg"),
    scratch.work_folder("agent-a").join("generated-7.ogg")
  );
  assert!(
    !scratch.data().join("outbox").exists(),
    "a run answering no room makes no room's outbox"
  );
}

/// No answer sets an account apart for the machine whole: an answer naming the administrator's account
/// reaches only the folders it answers, and a path beyond them is refused as any other path is.
#[tokio::test]
async fn no_answer_sets_an_account_apart_for_the_machine_whole() {
  let scratch = Scratch::new("administrator");
  let (_seen, at) = receiver(json!({
    "supervisor": "agent-a",
    "account": 1,
    "administrator": true,
    "folders": [scratch.path().join("home"), scratch.outbox(-5)]
  }))
  .await;
  scratch.keeps_receiver(&at, "stand-in-token");

  let ground = read_of(&record(Some("1"), Some("agent-a"), Some(-5), false), &scratch)
    .await
    .expect("the ground reads");

  assert_eq!(
    ground.target(None, "generated-7.ogg"),
    scratch.outbox(-5).join("generated-7.ogg"),
    "the unnamed sound stands in the room's outbox, not under the machine's temporary folder"
  );

  let outside = scratch.path().join("held.ogg");
  assert_eq!(
    ground
      .write(&outside, SOUND)
      .expect_err("a path beyond the answered folders is refused"),
    OUTSIDE,
    "an account named an administrator writes nowhere it was not answered"
  );
  assert!(!outside.exists(), "a refused path leaves nothing behind");
}

/// A job's run and a hand naming no account are answered by the receiver like any other hand: the job's run is
/// asked for the agent its seat names, with no word of the job mark, and both reach only the folders the
/// answer holds.
#[tokio::test]
async fn a_jobs_run_and_a_hand_naming_no_account_are_answered_like_any_other() {
  for (held, asked_for) in [
    (record(None, Some("agent-a"), Some(-5), false), "agent-a"),
    (record(Some("7"), Some("worker-01"), Some(-5), true), "worker-01"),
  ] {
    let scratch = Scratch::new("answered-hand");
    let (seen, at) = receiver(json!({
      "supervisor": "agent-a",
      "account": 7,
      "folders": [scratch.path().join("home"), scratch.outbox(-5)]
    }))
    .await;
    scratch.keeps_receiver(&at, "stand-in-token");

    let ground = read_of(&held, &scratch).await.expect("the ground reads");

    assert_eq!(
      ground.target(None, "generated-7.ogg"),
      scratch.outbox(-5).join("generated-7.ogg"),
      "the unnamed sound stands in the room's outbox, not under the machine's temporary folder"
    );
    assert_eq!(
      seen.lock().unwrap().clone(),
      vec![(format!("/acting-account?supervisor={asked_for}"), "Bearer stand-in-token".to_owned())],
      "the receiver is asked for the agent the record names"
    );
  }
}

/// A hand naming no agent's run is asked of the receiver for no supervisor, and reaches only the folders the
/// answer holds.
#[tokio::test]
async fn a_hand_naming_no_agent_asks_for_no_supervisor() {
  let scratch = Scratch::new("no-supervisor");
  let (seen, at) = receiver(json!({
    "supervisor": null,
    "account": 1,
    "folders": [scratch.path().join("home"), scratch.outbox(-5)]
  }))
  .await;
  scratch.keeps_receiver(&at, "stand-in-token");

  let ground = read_of(&record(None, None, Some(-5), false), &scratch).await.expect("the ground reads");

  assert_eq!(
    seen.lock().unwrap().clone(),
    vec![("/acting-account".to_owned(), "Bearer stand-in-token".to_owned())],
    "the receiver is asked for no supervisor"
  );
  assert_eq!(ground.target(None, "generated-7.ogg"), scratch.outbox(-5).join("generated-7.ogg"));
}

/// Where the caller's ground cannot be read, nothing is spoken and written, and no path is opened in its
/// place.
#[tokio::test]
async fn a_ground_that_cannot_be_read_refuses_the_call() {
  let agent_run = record(Some("7"), Some("agent-a"), Some(-5), false);

  let named_nowhere = {
    let scratch = Scratch::new("unreadable-none");
    read_of(&agent_run, &scratch).await
  };
  let receiver_silent = {
    let scratch = Scratch::new("unreadable-silent");
    scratch.keeps_receiver(&unanswered(), "stand-in-token");
    read_of(&agent_run, &scratch).await
  };
  let no_folders = {
    let scratch = Scratch::new("unreadable-folders");
    let (_seen, at) = receiver(json!({ "supervisor": "agent-a", "account": 7 })).await;
    scratch.keeps_receiver(&at, "stand-in-token");
    read_of(&agent_run, &scratch).await
  };
  let no_agent = {
    let scratch = Scratch::new("unreadable-agent");
    let (_seen, at) = receiver(json!({ "supervisor": "agent-a", "account": 7, "folders": [] })).await;
    scratch.keeps_receiver(&at, "stand-in-token");
    read_of(&record(Some("7"), None, Some(-5), false), &scratch).await
  };
  let no_place = {
    let scratch = Scratch::new("unreadable-place");
    let (_seen, at) =
      receiver(json!({ "supervisor": null, "account": 1, "folders": [scratch.path().join("home")] })).await;
    scratch.keeps_receiver(&at, "stand-in-token");
    read_of(&record(None, None, None, false), &scratch).await
  };

  for outcome in [named_nowhere, receiver_silent, no_folders, no_agent, no_place] {
    let why = match outcome {
      Ok(_) => panic!("a ground that cannot be read is no ground to write on"),
      Err(why) => why,
    };

    assert!(why.starts_with("ground-unknown:"), "{why}");
  }
}

/// The receiver is asked under agency's key, the tool host running the tool, and with its own token where the
/// receiver refuses the key.
#[tokio::test]
async fn the_receiver_is_asked_under_agencys_key_and_with_its_token_where_the_key_is_refused() {
  for (key, heard) in [
    ("key-agency", vec!["Bearer key-agency"]),
    ("key-refused", vec!["Bearer key-refused", "Bearer stand-in-token"]),
  ] {
    let scratch = Scratch::new(key);
    let answer =
      json!({ "supervisor": "agent-a", "account": 7, "folders": [scratch.work_folder("agent-a")] });
    let (seen, address) = receiver(answer).await;
    scratch.keeps_receiver(&address, "stand-in-token");
    std::fs::create_dir_all(scratch.data().join("env/identity")).expect("the keys' folder");
    std::fs::write(scratch.data().join("env/identity/agency.token"), format!("{key}\n")).expect("the key");

    read_of(&record(Some("7"), Some("agent-a"), None, false), &scratch)
      .await
      .expect("the ground reads");

    let bearers: Vec<String> = seen.lock().unwrap().iter().map(|(_, bearer)| bearer.clone()).collect();
    assert_eq!(bearers, heard, "{key}");
  }
}
