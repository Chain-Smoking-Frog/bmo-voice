//! A line spoken on a voice node (docs/voice-plan.md, 「The voice servers on the voice nodes」, 「Which node speaks
//! a line」, 「How a line crosses」, 「When the nodes are out of reach」). The server listens on the node's loopback
//! alone, so every call goes through the node's own shell: the request handed in on standing input, the asker
//! started apart on the node, its answer and the line's stage asked after until it is there, the wav carried back
//! and every file of the call removed, the asker ended first where the call is let go of before it. Every command
//! answers within the node's answer clock, and a line standing still on the node ends on its progress clock
//! (docs/boundary-api.md, 「The clocks」). The OGG/Opus encode stays on this machine. A call of the speech server on a
//! node goes the same road, curl its asker (docs/boundary-api.md, 「The speech API」).
//!
//! Which node speaks a line is the card the arbiter's master grants it ([`super::card`]); how that node is reached is
//! the node service's answer for it. The card is held for the whole of the line, and a node out of reach is never
//! quietly replaced by this machine's card.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::{card, shell_word, synth};
use crate::context::Clocks;
use crate::now_ms;
use crate::script::reading::Language;
use crate::settings::Settings;
use crate::store::voices::VoiceRow;
use crate::units::Units;
use crate::units::arbiter::Ask;
use crate::units::hub::{ExecEnd, HubTarget, hub_exec};
use crate::units::node::Reach;

/// The voice's own name: the service the arbiter's master grants its cards of, and the one a node's row may reserve
/// the node for.
pub const SERVICE: &str = "voice";

/// The start of every synthesis's work key, `voice:synthesis:<synthesisId>`: the key its demand is asked with.
pub const WORK: &str = "voice:synthesis:";

/// The work key a synthesis's demand for its card is asked with.
pub fn work_key(synthesis: i64) -> String {
  format!("{WORK}{synthesis}")
}

// Where everything lands on the node, relative to its home, the port the server listens on there, and the token
// file beside the node's other configuration.
const PLACE: &str = "bmo-voice";
const PORT: u16 = 7432;
const TOKEN: &str = ".config/bmo-voice/token";

// The node's own copy of the speech server's token, relative to its home.
const SPEECH_TOKEN: &str = ".config/bmo-voice/speech.token";

// What the wait on a call of the speech server says once curl has ended: `done`, curl's exit, the answer's status and
// the size of its body, then curl's complaint where it failed, or the start of a body that is not a 2xx.
const SPEECH_DONE: &str = r#"e=$(cat "$c.code"); s=$(cat "$c.status"); echo "done $e ${s:-000} $(stat -c %s "$c.out" 2>/dev/null || echo 0)"; if [ "$e" != 0 ]; then tail -c 300 "$c.err" | tr '\n' ' '; else case $s in 2??) ;; *) head -c 300 "$c.out" | tr '\n' ' ';; esac; fi"#;

// The start of a call's command exits with this where the server is not installed on the node.
const NOT_INSTALLED: i32 = 4;

// The engine environment's interpreter under the node's place (`docs/voice-plan.md`, 「The environments」).
const ENGINE_PYTHON: &str = "fish-speech/.venv/bin/python";

// The longest one wait on the node lasts, a piece well inside what a hub node lets one command run; the wait is
// asked again until the asker lets go.
const ASK_WAIT_SECONDS: i64 = 10;

// What every call sweeps from the node's call folder first: the files of a call whose asker has let go of its lock
// and of which nothing has been written for an hour, and any file an hour old with no lock of its own beside it. A
// call whose asker still holds its lock is never swept, however long it runs; a fresh call is passed over before its
// lock is even tried, so the sweep never stands in the way of a call starting.
const SWEEP: &str = r#"for l in "$d"/*.lock; do [ -e "$l" ] || continue; c="${l%.lock}"; [ -z "$(find "$d" -maxdepth 1 -name "${c##*/}.*" -mmin -60 -print -quit)" ] && flock -n "$l" true 2>/dev/null && rm -f "$c".*; done
find "$d" -maxdepth 1 -type f ! -name "*.lock" -mmin +60 | while IFS= read -r f; do [ -e "${f%.*}.lock" ] || rm -f "$f"; done"#;

// ssh reports its own failure to connect, log in or keep the channel as this; every other code is the command's.
const SSH_FAILED: i32 = 255;

// How much of a file one command carries back from the node. A hub node's hub ends a command whose output passes
// 8 MiB, and base64 writes four bytes for every three, so a minute and a half of wav is past it in one piece.
const SLICE_BYTES: u64 = 4 * 1024 * 1024;

/// How a call to a node failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
  /// No connection: the node down, its hub or agent gone, the server not installed or not listening.
  Unreachable,
  /// The server said no: a wrong token, a voice it does not hold.
  Refused,
  /// The server took the line and failed to speak it, or the node failed to start asking.
  Failed,
  /// An answer that is not a wav.
  BadAnswer,
  /// The node's card stayed held by other work for the whole of the server's own wait for its turn.
  Taken,
  /// The voice's files stand outside the voices root, the only layout a node mirrors.
  Elsewhere,
}

impl Failure {
  fn word(self) -> &'static str {
    match self {
      Self::Unreachable => "unreachable",
      Self::Refused => "refused",
      Self::Failed => "failed",
      Self::BadAnswer => "bad-answer",
      Self::Taken => "taken",
      Self::Elsewhere => "elsewhere",
    }
  }
}

/// A node's failure: its kind, the server's status and its own reason where it gave them — never the line, so a
/// run's log may carry it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeError {
  pub kind: Failure,
  pub status: Option<i64>,
  pub reason: Option<String>,
}

impl NodeError {
  fn new(kind: Failure, status: Option<i64>, reason: Option<String>) -> Self {
    Self {
      kind,
      status,
      reason,
    }
  }
}

impl fmt::Display for NodeError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "voice node {}", self.kind.word())?;

    if let Some(status) = self.status {
      write!(f, " ({status})")?;
    }

    if let Some(reason) = &self.reason {
      write!(f, ": {reason}")?;
    }

    Ok(())
  }
}

/// Why a line was not spoken on a node: a request no node could take, the failure of the node granted, named, or a
/// failure here: the master's refusal of its card or this machine's own encode step.
#[derive(Debug)]
pub enum NotSpoken {
  Node(NodeError),
  OnNode(String, NodeError),
  Here(String),
}

impl fmt::Display for NotSpoken {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Node(error) => error.fmt(f),
      Self::OnNode(node, error) => write!(f, "on {node}: {error}"),
      Self::Here(why) => f.write_str(why),
    }
  }
}

impl From<NodeError> for NotSpoken {
  fn from(error: NodeError) -> Self {
    Self::Node(error)
  }
}

fn unreachable(reason: impl Into<String>) -> NodeError {
  NodeError::new(Failure::Unreachable, None, Some(reason.into()))
}

/// What a command run in a node's shell came to.
struct ShellRun {
  code: Option<i32>,
  stdout: Vec<u8>,
  stderr: String,
}

/// How a node's own shell is reached: an ssh node over a batch login, a hub node through its hub; a node whose login
/// answers in PowerShell runs no bash command and is out of reach.
#[derive(Clone)]
enum Reached {
  Ssh { args: Vec<String>, host: String },
  Hub(HubTarget),
  PowerShell(String),
}

/// A node's own shell: a command run there as bash runs it, with bytes on its standing input, each command answering
/// within the node's answer clock or failing as the node not answering, and a line on it ending on its progress
/// clock.
#[derive(Clone)]
pub struct NodeShell {
  reached: Reached,
  clocks: Clocks,
}

impl NodeShell {
  // A failure to reach the node at all, or a command it did not answer within the clock, as the call's error; a
  // command that ran and failed is a run.
  async fn run(&self, command: &str, input: Option<&[u8]>) -> Result<ShellRun, String> {
    let within = self.clocks.node_answer;

    self
      .clocks
      .within(within, self.reached.run(command, input))
      .await
      .unwrap_or_else(|| Err(format!("it did not answer within {}", span(within))))
  }

  // A whole file on the node, carried back as its bytes a slice to a command, each slice inside what one command
  // may answer with.
  async fn get(&self, path: &str) -> Result<Vec<u8>, String> {
    let sized = self.run(&format!("stat -c %s {}", shell_word(path)), None).await?;

    if sized.code != Some(0) {
      return Err(unread(path, &sized));
    }

    let size = String::from_utf8_lossy(&sized.stdout)
      .trim()
      .parse()
      .map_err(|_| format!("{path} told no size on the node"))?;

    self.carry(path, size).await
  }

  // The `size` bytes of a file on the node, carried back a slice to a command.
  async fn carry(&self, path: &str, size: u64) -> Result<Vec<u8>, String> {
    let word = shell_word(path);
    let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or_default());

    while (bytes.len() as u64) < size {
      let from = bytes.len() as u64 + 1;
      let ran = self
        .run(&format!("tail -c +{from} {word} | head -c {SLICE_BYTES} | base64 -w0"), None)
        .await?;

      if ran.code != Some(0) {
        return Err(unread(path, &ran));
      }

      let slice = STANDARD
        .decode(String::from_utf8_lossy(&ran.stdout).split_whitespace().collect::<String>())
        .map_err(|why| format!("{path} came back unreadable: {why}"))?;

      if slice.is_empty() {
        return Err(format!("{path} ended short of its {size} bytes on the node"));
      }

      bytes.extend_from_slice(&slice);
    }

    Ok(bytes)
  }
}

impl Reached {
  async fn run(&self, command: &str, input: Option<&[u8]>) -> Result<ShellRun, String> {
    match self {
      Self::Ssh { args, host } => {
        let mut child = tokio::process::Command::new("ssh")
          .args(args)
          .arg(format!("bash -c {}", shell_word(command)))
          .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
          .stdout(Stdio::piped())
          .stderr(Stdio::piped())
          .kill_on_drop(true)
          .spawn()
          .map_err(|why| format!("ssh could not be started: {why}"))?;

        if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
          stdin
            .write_all(bytes)
            .await
            .map_err(|why| format!("ssh to {host} took no input: {why}"))?;
        }

        let done = child.wait_with_output().await.map_err(|why| format!("ssh to {host} failed: {why}"))?;
        let stderr = String::from_utf8_lossy(&done.stderr).into_owned();

        if done.status.code() == Some(SSH_FAILED) {
          return Err(format!("ssh to {host} failed: {}", tail(stderr.trim(), 300)));
        }

        Ok(ShellRun {
          code: done.status.code(),
          stdout: done.stdout,
          stderr,
        })
      }
      Self::Hub(target) => {
        let mut env = BTreeMap::new();
        let mut text = format!("{{\n{command}\n}} < /dev/null");

        if let Some(bytes) = input {
          env.insert("BMO_NODE_INPUT".to_owned(), STANDARD.encode(bytes));
          text = format!("printf '%s' \"$BMO_NODE_INPUT\" | base64 -d | {{\n{command}\n}}");
        }

        let lines = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let started = std::sync::Arc::new(Mutex::new(None));
        let gathered = std::sync::Arc::clone(&lines);
        let end = hub_exec(target, &text, &env, started, move |line: &str| {
          gathered.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(line.to_owned());
        })
        .await;
        let stdout = lines.lock().unwrap_or_else(std::sync::PoisonError::into_inner).join("\n");

        match end {
          ExecEnd::Exit { code, stderr } => Ok(ShellRun {
            code: code.and_then(|code| i32::try_from(code).ok()),
            stdout: stdout.into_bytes(),
            stderr,
          }),
          ExecEnd::Error(why) => Err(why),
        }
      }
      Self::PowerShell(address) => {
        Err(format!("{address} answers in Windows PowerShell and runs no bash command"))
      }
    }
  }
}

fn unread(path: &str, ran: &ShellRun) -> String {
  format!("{path} could not be read on the node: {}", tail(ran.stderr.trim(), 300))
}

fn tail(text: &str, most: usize) -> String {
  let count = text.chars().count();

  text.chars().skip(count.saturating_sub(most)).collect()
}

/// A span as a person reads it: whole seconds where it is whole, tenths otherwise.
pub fn span(span: Duration) -> String {
  if span.subsec_millis() == 0 {
    format!("{} s", span.as_secs())
  } else {
    format!("{:.1} s", span.as_secs_f64())
  }
}

/// The shell of a node by its name, as the node service says it is reached within the node service's clock, every
/// command on it answering within the node's answer clock, both counted on `clocks`. A name the service does not
/// list, a node that cannot be reached as it stands, a node its role reserves for other services, and a node service
/// that does not answer within its clock are all the node out of reach.
pub async fn node_shell(units: &Units, name: String, clocks: &Clocks) -> Result<NodeShell, NodeError> {
  let service_within = clocks.node_service;
  let silent =
    || unreachable(format!("the node service did not answer for {name} within {}", span(service_within)));
  let target = clocks
    .within(service_within, units.node.target(name.clone()))
    .await
    .ok_or_else(silent)?
    .map_err(|why| unreachable(format!("there is no reachable node called {name}: {why}")))?;

  if let Some(role) =
    target.role.as_deref().filter(|role| !role.split('+').any(|service| service == SERVICE))
  {
    return Err(unreachable(format!("{name} is reserved for {role} and carries no {SERVICE}")));
  }

  let reached = match target.reach {
    Reach::Hub {
      hub_url,
      token_file,
      agent,
    } => Reached::Hub(HubTarget {
      hub_url,
      agent,
      token_file,
    }),
    Reach::Ssh {
      host, port, shell, ..
    } if shell.as_deref() == Some("powershell") => Reached::PowerShell(format!("{host}:{port}")),
    Reach::Ssh { host, .. } => {
      let args = clocks
        .within(service_within, units.node.login(name.clone()))
        .await
        .ok_or_else(silent)?
        .map_err(|why| unreachable(why.to_string()))?
        .ok_or_else(|| unreachable(format!("{name} has no SSH route")))?;

      Reached::Ssh { args, host }
    }
  };

  Ok(NodeShell {
    reached,
    clocks: clocks.clone(),
  })
}

// A path as a name under the voices root, or none where it stands outside.
fn under(root: &Path, path: &str) -> Option<String> {
  Path::new(path)
    .strip_prefix(root)
    .ok()
    .map(|name| name.to_string_lossy().into_owned())
    .filter(|name| !name.is_empty())
}

/// What the node is asked for one line in one voice: the row's folder named under the voices root, which is all the
/// node's copy shares, with the seed, the delivery and the sentence switch the row speaks with, and the language the
/// line is said in, which picks its delivery clip (`docs/voice-plan.md`, 「What it answers」). The delivery
/// instruction is handed over in English, put into English through the gate where it is written otherwise
/// (`docs/boundary-api.md`, 「bmo-gate」); the line's words stay as written.
pub async fn request(
  units: &Units,
  voice: &VoiceRow,
  text: &str,
  language: Language,
  root: &Path,
) -> Result<Value, NodeError> {
  let checkpoint = under(root, &voice.checkpoint).ok_or_else(|| {
    NodeError::new(
      Failure::Elsewhere,
      None,
      Some(format!("{} is not under {}", voice.name, root.display())),
    )
  })?;

  let what = format!("the delivery instruction of {}", voice.name);
  let style = crate::units::gate::english(units.gate.as_ref(), &voice.style, &what).await;

  Ok(json!({
    "text": text, "checkpoint": checkpoint, "seed": voice.seed, "style": style, "sentences": voice.by_sentence,
    "language": language.code(),
  }))
}

// The node's interpreter running the server file, as a line of the node's shell.
fn on_node() -> String {
  format!(r#""$HOME/{PLACE}/{ENGINE_PYTHON}" "$HOME/{PLACE}/voice-fish.py""#)
}

// The folder a call's files stand in on the node, as a line of the node's shell.
fn call_folder() -> String {
  format!(r#"d="$HOME/{PLACE}/spoken""#)
}

// Starts an asker apart from the call, in a process group of its own whose id stands beside the call's files, and
// says where those files stand. The call's lock is taken before any of its files is written, and the asker holds it
// from before this returns until it has written its exit, so the moment it lets go is the moment its answer is there.
// `ready` is what the node is checked for first; `asker` is a shell script reading the call's folder as `$1`, its id
// as `$2` and `arguments` from `$3` on, with no single quote in it.
fn start_command(id: &str, ready: Option<&str>, asker: &str, arguments: &[&str]) -> String {
  let words: String = [id].iter().chain(arguments).map(|word| format!(" {}", shell_word(word))).collect();
  let mut lines = vec![
    call_folder(),
    r#"mkdir -p "$d" && chmod 700 "$d" || exit 3"#.to_owned(),
    SWEEP.to_owned(),
  ];

  lines.extend(ready.map(str::to_owned));
  lines.extend([
    "umask 077".to_owned(),
    format!(r#"exec 9> "$d/{id}.lock" && flock -n 9 || exit 3"#),
    format!(r#"cat > "$d/{id}.in" || exit 3"#),
    format!(
      r#"setsid sh -c '{asker}; echo $? > "$1/$2.code"' sh "$d"{words} < /dev/null > /dev/null 2>&1 &"#
    ),
    format!(r#"echo $! > "$d/{id}.pid""#),
    "exec 9>&-".to_owned(),
    r#"printf '%s\n' "$d""#.to_owned(),
  ]);
  lines.join("\n")
}

// The voice's asker of one line, the server handed the call's stage file, where it writes where the line stands.
fn line_start_command(id: &str) -> String {
  let installed = format!(
    r#"[ -x "$HOME/{PLACE}/{ENGINE_PYTHON}" ] || {{ echo "the voice server is not installed on this node" >&2; exit {NOT_INSTALLED}; }}"#
  );
  let asker = format!(
    r#"{} --ask --port {PORT} --token-file "$HOME/{TOKEN}" --request "$1/$2.in" --wav "$1/$2.wav" --stage "$1/$2.stage" > "$1/$2.out" 2> "$1/$2.err""#,
    on_node()
  );

  start_command(id, Some(&installed), &asker, &[])
}

// curl as the asker of the speech server at `url`: the node's own token handed to it on its standard input, the
// call's `.in` sent where the call has a `body`, the answer's body into `.out` and its status into `.status`.
fn speech_start_command(id: &str, method: &str, url: &str, body: bool, within: Duration) -> String {
  let send = if body {
    r#" -H "Content-Type: application/json" --data-binary @"$1/$2.in""#
  } else {
    ""
  };
  let asker = format!(
    r#"{{ t=$(cat "$HOME/{SPEECH_TOKEN}") && printf "header = \"Authorization: Bearer %s\"\n" "$t" | curl -sS -K - -X {method}{send} --max-time {} -o "$1/$2.out" -w "%{{http_code}}" "$3"; }} > "$1/$2.status" 2> "$1/$2.err""#,
    within.as_secs_f64()
  );

  start_command(id, None, &asker, &[url])
}

// The folder a start command named, or why the node did not start asking.
fn started_in(begun: &ShellRun) -> Result<String, String> {
  let named = String::from_utf8_lossy(&begun.stdout)
    .trim()
    .lines()
    .last()
    .unwrap_or_default()
    .trim()
    .to_owned();

  if begun.code != Some(0) || !named.starts_with('/') {
    return Err(format!("the node did not start asking: {}", tail(begun.stderr.trim(), 300)));
  }

  Ok(named)
}

// Ends a call on the node: where `asker` holds, the asker's process group is ended first, so the server sees its line
// let go; then every file of the call is removed.
fn end_command(id: &str, asker: bool) -> String {
  let id = shell_word(id);
  let mut lines = vec![call_folder()];

  if asker {
    lines.push(format!(r#"[ -f "$d/"{id}.pid ] && kill -TERM -- -"$(cat "$d/"{id}.pid)" 2>/dev/null"#));
  }

  lines.push(format!(r#"rm -f "$d/"{id}.*"#));
  lines.join("\n")
}

// Waits on the node, `seconds` at most, for the asker to let go of the call's lock, then runs `done` where it has
// written its exit, says `gone` where it ended without writing it, or runs `waiting`. Both name the call's files as
// `$c.code` and its kin.
fn wait_command(dir: &str, id: &str, seconds: i64, done: &str, waiting: &str) -> String {
  [
    format!("c={}/{}", shell_word(dir), shell_word(id)),
    format!(r#"[ -f "$c.code" ] || flock -w {seconds} -s "$c.lock" true 2>/dev/null"#),
    r#"if flock -n -s "$c.lock" true 2>/dev/null; then free=1; else free=0; fi"#.to_owned(),
    format!(r#"if [ -f "$c.code" ]; then {done}; elif [ $free = 1 ]; then echo gone; else {waiting}; fi"#),
  ]
  .join("\n")
}

// A line's wait: `done <code>` followed by the asker's answer and the tail of its error stream folded onto one line,
// or `waiting` followed by the line's stage as the server last wrote it and the moment any line's stage in the folder
// last changed.
fn await_command(dir: &str, id: &str, seconds: i64) -> String {
  let done = r#"echo "done $(cat "$c.code")"; cat "$c.out"; echo; tail -c 1000 "$c.err" | tr '\n' ' '"#;
  let waiting = format!(
    r#"echo waiting; [ -f "$c.stage" ] && printf 'stage %s\n' "$(head -c 2000 "$c.stage" | tr '\n' ' ')"; printf 'moved %s\n' "$(find {} -maxdepth 1 -name '*.stage' -printf '%T@\n' 2>/dev/null | sort -n | tail -n 1)""#,
    shell_word(dir)
  );

  wait_command(dir, id, seconds, done, &waiting)
}

/// What the asker on the node wrote once it had its answer.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
  status: Option<i64>,
  error: Option<String>,
  seconds: Option<f64>,
  load_seconds: Option<f64>,
  speak_seconds: Option<f64>,
  load_parts: Option<String>,
  checkpoint: Option<String>,
}

fn failure_of(asked: &Asked) -> NodeError {
  let error = asked.error.clone();

  let Some(status) = asked.status else {
    let kind = match error.as_deref() {
      Some(error) if error.starts_with("token") => Failure::Refused,
      _ => Failure::Unreachable,
    };

    return NodeError::new(kind, None, error);
  };

  // The server's 503 is the node's card arbiter giving the voice no place on the card: the line did not get its
  // turn there, and its demand is read again.
  let kind = match status {
    503 => Failure::Taken,
    500.. => Failure::Failed,
    _ => Failure::Refused,
  };

  NodeError::new(kind, Some(status), error)
}

/// Where a line stands on its voice server, as the server writes it into the call's stage file: the stage's kind,
/// its count of steps, which grows with every change, and an English sentence saying it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Staged {
  pub stage: String,
  #[serde(default)]
  pub step: u64,
  #[serde(default)]
  pub said: String,
}

// What one look at a waiting call read: the line's stage, where the server wrote one, and the moment any line of the
// server last moved, as the node's clock writes it.
#[derive(Default, PartialEq, Eq)]
struct Look {
  stage: Option<Staged>,
  moved: String,
}

fn look_of(lines: &[&str]) -> Look {
  let mut look = Look::default();

  for line in lines {
    if let Some(stage) = line.strip_prefix("stage ") {
      look.stage = serde_json::from_str(stage.trim()).ok();
    } else if let Some(moved) = line.strip_prefix("moved ") {
      moved.trim().clone_into(&mut look.moved);
    }
  }

  look
}

// Waits on the node, a piece at a time, until the asker has ended: what it wrote, or how it ended without it. Each
// stage the server writes for the line is handed to `told` as it changes; a line whose stage and whose server's
// every line stand still for the node's progress clock fails, naming where it stood. A move is counted before it is
// told, so whoever hears of it finds the progress clock already started again.
async fn ask_after(
  shell: &NodeShell,
  dir: &str,
  id: &str,
  told: &mut (dyn FnMut(&Staged) + Send),
) -> Result<Asked, NodeError> {
  let clocks = &shell.clocks;
  let still = clocks.node_still;
  let mut seen = Look::default();
  let mut moved_at = clocks.now();

  loop {
    let polled = shell.run(&await_command(dir, id, ASK_WAIT_SECONDS), None).await.map_err(unreachable)?;
    let said = String::from_utf8_lossy(&polled.stdout).into_owned();
    let lines: Vec<&str> = said.split('\n').collect();
    let first = lines.first().map(|line| line.trim()).unwrap_or_default();

    if first == "gone" {
      return Err(NodeError::new(
        Failure::Failed,
        None,
        Some("the asker on the node ended without writing its end".to_owned()),
      ));
    }

    if let Some(code) = first.strip_prefix("done ").filter(|code| code.chars().all(|c| c.is_ascii_digit()))
    {
      if let Some(answer) = lines[1..].iter().find(|line| line.trim().starts_with('{'))
        && let Ok(asked) = serde_json::from_str::<Asked>(answer)
      {
        return Ok(asked);
      }

      let rest: Vec<&str> =
        lines[1..].iter().copied().filter(|line| !line.trim().starts_with('{')).collect();
      let rest = tail(rest.join(" ").trim(), 300);

      return Err(NodeError::new(
        Failure::Failed,
        None,
        Some(format!(
          "the asker on the node ended {code} without an answer{}",
          if rest.is_empty() { String::new() } else { format!(": {rest}") }
        )),
      ));
    }

    let look = look_of(&lines[1..]);

    if look != seen {
      moved_at = clocks.now();

      if let Some(stage) = look.stage.as_ref().filter(|stage| seen.stage.as_ref() != Some(*stage)) {
        told(stage);
      }

      seen = look;
    } else if clocks.now() - moved_at >= still {
      let at = seen
        .stage
        .as_ref()
        .map_or("before the voice server wrote any stage", |stage| stage.said.as_str());

      return Err(NodeError::new(
        Failure::Failed,
        None,
        Some(format!("the line stood still for {} at: {at}", span(still))),
      ));
    }
  }
}

/// The node's own account of a line it spoke.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spoken {
  pub seconds: f64,
  /// What the node measured besides `seconds`; none where its answer does not carry it.
  pub load_seconds: Option<f64>,
  pub speak_seconds: Option<f64>,
  /// What the load and the line's first capture took part by part, in the node's own words.
  pub load_parts: Option<String>,
  pub checkpoint: Option<String>,
}

// One call on a node, ended there however its speaking ends: where it is let go of before its asker ended, dropped by
// a clock, a stop or a failure, the asker's process group is ended and the call's files removed, on a task of its
// own, since nothing waits on that.
struct Call {
  shell: NodeShell,
  id: String,
  ended: bool,
}

impl Call {
  fn new(shell: &NodeShell) -> Self {
    Self {
      shell: shell.clone(),
      id: format!("{:x}-{:08x}", now_ms(), rand::random::<u32>()),
      ended: false,
    }
  }

  // The asker ended by itself: only its files are left to remove.
  async fn end(mut self) {
    self.ended = true;

    let _ = self.shell.run(&end_command(&self.id, false), None).await;
  }
}

impl Drop for Call {
  fn drop(&mut self) {
    if self.ended {
      return;
    }

    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
      return;
    };
    let shell = self.shell.clone();
    let command = end_command(&self.id, true);

    runtime.spawn(async move {
      let _ = shell.run(&command, None).await;
    });
  }
}

// One line spoken on the node, as the wav it answered, waited for until the asker on the node has ended or the line
// stands still for the node's progress clock; each stage the server writes is handed to `told`.
async fn speak_on_node(
  shell: &NodeShell,
  request: &Value,
  told: &mut (dyn FnMut(&Staged) + Send),
) -> Result<(Vec<u8>, Spoken), NodeError> {
  let call = Call::new(shell);
  let id = call.id.clone();
  let input = request.to_string();
  let begun = shell.run(&line_start_command(&id), Some(input.as_bytes())).await.map_err(unreachable)?;

  if begun.code == Some(NOT_INSTALLED) {
    let said = begun.stderr.trim();

    return Err(unreachable(if said.is_empty() {
      "the voice server is not installed on this node"
    } else {
      said
    }));
  }

  let named = started_in(&begun).map_err(|why| NodeError::new(Failure::Failed, None, Some(why)))?;
  let asked = ask_after(shell, &named, &id, told).await?;

  told(&staged(CARRIED, "its sound is carried back"));

  // The asker has ended: the line and its sound leave the node with the call, however what it wrote reads.
  let spoken = carried(shell, &named, &id, &asked).await;

  call.end().await;

  spoken
}

// The wav the asker wrote, carried back once its answer says the line was spoken.
async fn carried(
  shell: &NodeShell,
  dir: &str,
  id: &str,
  asked: &Asked,
) -> Result<(Vec<u8>, Spoken), NodeError> {
  if asked.status != Some(200) {
    return Err(failure_of(asked));
  }

  let wav = shell.get(&format!("{dir}/{id}.wav")).await.map_err(unreachable)?;

  if wav.len() < 44 || &wav[..4] != b"RIFF" {
    return Err(NodeError::new(
      Failure::BadAnswer,
      asked.status,
      Some("the answer is not a wav".to_owned()),
    ));
  }

  Ok((wav, spoken_from(asked)?))
}

fn spoken_from(asked: &Asked) -> Result<Spoken, NodeError> {
  let seconds = asked.seconds.ok_or_else(|| {
    NodeError::new(
      Failure::BadAnswer,
      asked.status,
      Some("the answer names no `seconds` the sound runs".to_owned()),
    )
  })?;

  Ok(Spoken {
    seconds,
    load_seconds: asked.load_seconds,
    speak_seconds: asked.speak_seconds,
    load_parts: asked.load_parts.clone(),
    checkpoint: asked.checkpoint.clone(),
  })
}

/// What a node's answer to a line says of its speaking: refused where it names no `seconds`.
pub fn spoken_of(answer: &str) -> Result<Spoken, NodeError> {
  let asked = serde_json::from_str::<Asked>(answer).map_err(|why| {
    NodeError::new(Failure::BadAnswer, None, Some(format!("the answer does not read: {why}")))
  })?;

  spoken_from(&asked)
}

/// What a node's server says of itself: the checkpoint it holds loaded, whether it is speaking this moment,
/// whether its card has room for the model, and whether other work holds the card's lock this moment.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Health {
  pub loaded: Option<String>,
  pub busy: bool,
  pub room: Option<bool>,
  pub card_taken: Option<bool>,
}

/// The node's server asked what it holds, its answer waited for. A node that cannot be asked, or a server that is
/// not listening, is out of reach.
pub async fn health(shell: &NodeShell) -> Result<Health, NodeError> {
  let ran = shell
    .run(&format!(r#"{} --ask --port {PORT} --token-file "$HOME/{TOKEN}""#, on_node()), None)
    .await
    .map_err(unreachable)?;
  let said = String::from_utf8_lossy(&ran.stdout).into_owned();
  let last = said.trim().lines().last().unwrap_or_default();

  #[derive(Deserialize)]
  struct Answer {
    status: Option<i64>,
    error: Option<String>,
    health: Option<Health>,
  }

  let answer: Answer = serde_json::from_str(last).map_err(|_| {
    let stderr = ran.stderr.trim();

    unreachable(tail(if stderr.is_empty() { "the server's asker said nothing" } else { stderr }, 300))
  })?;

  match answer {
    Answer {
      status: Some(200),
      health: Some(health),
      ..
    } => Ok(health),
    Answer { status, error, .. } => Err(NodeError::new(Failure::Unreachable, status, error)),
  }
}

/// One call of the speech server on its node, made there by curl under the node's own copy of the token: the answer's
/// status, with its whole body where it is a 2xx and the start of it where it is not. How long the call as a whole
/// may take is the caller's to bound; a call let go of is ended on the node.
pub async fn speech_on_node(
  shell: &NodeShell,
  method: &str,
  url: &str,
  body: Option<&[u8]>,
) -> Result<(u16, Vec<u8>), String> {
  let call = Call::new(shell);
  let start = speech_start_command(&call.id, method, url, body.is_some(), shell.clocks.speech_answer);
  let dir = started_in(&shell.run(&start, body).await?)?;
  let wait = wait_command(&dir, &call.id, ASK_WAIT_SECONDS, SPEECH_DONE, "echo waiting");

  let done = loop {
    let polled = shell.run(&wait, None).await?;
    let said = String::from_utf8_lossy(&polled.stdout).into_owned();

    match said.split_whitespace().next() {
      Some("waiting") => {}
      Some("done") => break said,
      Some("gone") => return Err("curl on the node ended without writing its end".to_owned()),
      _ => return Err(format!("the wait on the node failed: {}", tail(polled.stderr.trim(), 300))),
    }
  };

  // curl has ended: the call's files leave the node however what it wrote reads.
  let answer = speech_answered(shell, &format!("{dir}/{}.out", call.id), &done).await;

  call.end().await;

  answer
}

// The answer a finished wait names, its body at `out`.
async fn speech_answered(shell: &NodeShell, out: &str, done: &str) -> Result<(u16, Vec<u8>), String> {
  let (first, rest) = done.split_once('\n').unwrap_or((done, ""));
  let unreadable = || format!("the wait on the node answered {first:?}");
  let &[_, code, status, size] = first.split_whitespace().collect::<Vec<_>>().as_slice() else {
    return Err(unreadable());
  };

  if code != "0" {
    return Err(format!("curl on the node ended {code}: {}", rest.trim()));
  }

  let status: u16 = status.parse().map_err(|_| unreadable())?;
  let size: u64 = size.parse().map_err(|_| unreadable())?;
  let body = if (200..300).contains(&status) {
    shell.carry(out, size).await?
  } else {
    rest.trim().as_bytes().to_vec()
  };

  Ok((status, body))
}

/// One line to speak on the card the master grants: the voice, the words and their language, where the sound goes, the demand asked
/// for the card, and the clocks of the node and the clock they are counted on: how long the node service may take to
/// say how the node is reached, how long one command on the node may take and how long the line may stand still on it.
pub struct Speech<'a> {
  pub units: &'a Units,
  pub settings: &'a Settings,
  pub voice: &'a VoiceRow,
  pub text: &'a str,
  pub language: Language,
  pub out: &'a Path,
  pub ask: &'a Ask,
  pub clocks: &'a Clocks,
}

/// Where a line stands on its way to a node, as it changes: waiting for its card, with what it waits on, or on the
/// node of the card granted, held by its demand, with where the line stands there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage<'a> {
  Waiting(&'a str),
  OnNode {
    demand: i64,
    node: &'a str,
    stage: &'a Staged,
  },
}

/// The line asked of its node, before the server has written any stage of it.
pub const ASKED: &str = "asked";

/// The line spoken, its sound carried back from the node.
pub const CARRIED: &str = "carried";

fn staged(stage: &str, said: &str) -> Staged {
  Staged {
    stage: stage.to_owned(),
    step: 0,
    said: said.to_owned(),
  }
}

/// Which node spoke a line, how long the run waited for its card, and the node's own account of the line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
  pub node: String,
  pub waited_ms: i64,
  pub spoken: Spoken,
}

/// The line spoken on the node of the card the master grants and encoded here into `out`, with nothing laid over
/// the voice (docs/voice-plan.md, 「Which node speaks a line」). The card is waited for however long its grant takes,
/// each stage told as it changes, and the speaking while the node answers and the line moves on it, each stage the
/// server writes told too; where the node's card arbiter gives the voice no place on the card, the demand is read
/// again until its card is granted again and the line is asked once more. The demand is given back however the line
/// ends.
pub async fn speak_on_card(
  speech: Speech<'_>,
  told: &mut (dyn FnMut(Stage<'_>) + Send),
) -> Result<Heard, NotSpoken> {
  let started = now_ms();
  let root = speech.settings.voices_folder();
  let request = request(speech.units, speech.voice, speech.text, speech.language, &root).await?;
  let arbiter = &speech.units.arbiter;
  let ledger = speech.settings.demands_folder();
  let mut held = card::hold(arbiter, &ledger, speech.ask, &mut |why| told(Stage::Waiting(why)))
    .await
    .map_err(NotSpoken::Here)?;

  let ended = loop {
    let waited_ms = now_ms() - started;
    let (demand, node) = (held.demand, held.node.clone());
    let mut on_node = |stage: &Staged| {
      told(Stage::OnNode {
        demand,
        node: &node,
        stage,
      })
    };

    on_node(&staged(ASKED, "the line is asked of the node"));

    let spoken = match node_shell(speech.units, node.clone(), speech.clocks).await {
      Ok(shell) => speak_on_node(&shell, &request, &mut on_node).await,
      Err(error) => Err(error),
    };

    match spoken {
      Ok((wav, spoken)) => {
        break encode(&wav, speech.out, speech.settings)
          .await
          .map_err(NotSpoken::Here)
          .map(|()| Heard {
            node: held.node.clone(),
            waited_ms,
            spoken,
          });
      }
      Err(error) if error.kind == Failure::Taken => {
        match card::again(arbiter, &ledger, &held, speech.ask, &mut |why| told(Stage::Waiting(why))).await {
          Ok(now) => held = now,
          Err(why) => break Err(NotSpoken::Here(why)),
        }
      }
      Err(error) => break Err(NotSpoken::OnNode(held.node.clone(), error)),
    }
  };

  card::give_back(arbiter, &ledger, held.demand).await;

  ended
}

// The wav the node spoke written out as OGG/Opus by the voice's encoder entry, the wav taken off the disk however
// the encode ends.
async fn encode(wav: &[u8], out: &Path, settings: &Settings) -> Result<(), String> {
  use std::os::unix::fs::OpenOptionsExt;

  let path = PathBuf::from(format!("{}.node.wav", out.display()));
  let written = std::fs::OpenOptions::new()
    .write(true)
    .create(true)
    .truncate(true)
    .mode(0o600)
    .open(&path)
    .and_then(|mut file| std::io::Write::write_all(&mut file, wav));
  let encoded = match written {
    Err(why) => Err(format!("the node's wav could not be written: {why}")),
    Ok(()) => synth::encode(&path, out, settings)
      .await
      .map_err(|why| format!("the encode step failed: {why}")),
  };

  let _ = std::fs::remove_file(&path);

  encoded
}
