//! A voice node's own shell (`docs/boundary-api.md`, 「The speech API」): how a node is reached, as the node service
//! answers for it, and a call of the speech server made there, curl its asker. The server listens on the node's
//! loopback alone, so every call goes through that shell: the request handed in on standing input, the asker started
//! apart on the node, its answer asked after until it is there and carried back, and every file of the call removed,
//! the asker ended first where the call is let go of before it. Every command answers within the node's answer clock.

use std::collections::BTreeMap;
use std::fmt;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tokio::io::AsyncWriteExt;

use super::shell_word;
use crate::context::Clocks;
use crate::now_ms;
use crate::units::Units;
use crate::units::hub::{ExecEnd, HubTarget, hub_exec};
use crate::units::node::Reach;

/// The voice's own name: the service the arbiter's master grants its cards of, and the one a node's row may reserve
/// the node for.
pub const SERVICE: &str = "voice";

/// The start of the work key every line forwarded by the speech API asks its demand with.
pub const WORK: &str = "voice:speech:";

// The folder of the voice's own on a node, and the node's own copy of the speech server's token, both relative to its
// home.
const PLACE: &str = "bmo-voice";
const SPEECH_TOKEN: &str = ".config/bmo-voice/speech.token";

// What the wait on a call of the speech server says once curl has ended: `done`, curl's exit, the answer's status and
// the size of its body, then curl's complaint where it failed, or the start of a body that is not a 2xx.
const SPEECH_DONE: &str = r#"e=$(cat "$c.code"); s=$(cat "$c.status"); echo "done $e ${s:-000} $(stat -c %s "$c.out" 2>/dev/null || echo 0)"; if [ "$e" != 0 ]; then tail -c 300 "$c.err" | tr '\n' ' '; else case $s in 2??) ;; *) head -c 300 "$c.out" | tr '\n' ' ';; esac; fi"#;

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

/// Why a voice node was not reached: the English reason, never the line, so a run's log may carry it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeError(String);

impl fmt::Display for NodeError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "voice node unreachable: {}", self.0)
  }
}

fn unreachable(reason: impl Into<String>) -> NodeError {
  NodeError(reason.into())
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
/// within the node's answer clock or failing as the node not answering.
#[derive(Clone)]
pub struct NodeShell {
  reached: Reached,
  clocks: Clocks,
}

impl NodeShell {
  /// Whether the node's shell runs a command now.
  pub async fn answers(&self) -> Result<(), NodeError> {
    let ran = self.run("true", None).await.map_err(unreachable)?;

    if ran.code != Some(0) {
      return Err(unreachable(tail(ran.stderr.trim(), 300)));
    }

    Ok(())
  }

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

// The folder a call's files stand in on the node, as a line of the node's shell.
fn call_folder() -> String {
  format!(r#"d="$HOME/{PLACE}/spoken""#)
}

// Starts curl as the asker of the speech server at `url`, apart from the call, in a process group of its own whose id
// stands beside the call's files, and says where those files stand. The call's lock is taken before any of its files
// is written, and the asker holds it from before this returns until it has written its exit, so the moment it lets go
// is the moment its answer is there. The node's own token is handed to curl on its standard input, the call's `.in`
// sent where the call has a `body`, the answer's body into `.out` and its status into `.status`.
fn start_command(id: &str, method: &str, url: &str, body: bool, within: Duration) -> String {
  let send = if body {
    r#" -H "Content-Type: application/json" --data-binary @"$1/$2.in""#
  } else {
    ""
  };
  let asker = format!(
    r#"{{ t=$(cat "$HOME/{SPEECH_TOKEN}") && printf "header = \"Authorization: Bearer %s\"\n" "$t" | curl -sS -K - -X {method}{send} --max-time {} -o "$1/$2.out" -w "%{{http_code}}" "$3"; }} > "$1/$2.status" 2> "$1/$2.err""#,
    within.as_secs_f64()
  );
  let words = format!(" {} {}", shell_word(id), shell_word(url));

  [
    call_folder(),
    r#"mkdir -p "$d" && chmod 700 "$d" || exit 3"#.to_owned(),
    SWEEP.to_owned(),
    "umask 077".to_owned(),
    format!(r#"exec 9> "$d/{id}.lock" && flock -n 9 || exit 3"#),
    format!(r#"cat > "$d/{id}.in" || exit 3"#),
    format!(
      r#"setsid sh -c '{asker}; echo $? > "$1/$2.code"' sh "$d"{words} < /dev/null > /dev/null 2>&1 &"#
    ),
    format!(r#"echo $! > "$d/{id}.pid""#),
    "exec 9>&-".to_owned(),
    r#"printf '%s\n' "$d""#.to_owned(),
  ]
  .join("\n")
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

// Waits on the node, a piece at a time, for the asker to let go of the call's lock, then says what it wrote where it
// has written its exit, `gone` where it ended without writing it, or `waiting`.
fn wait_command(dir: &str, id: &str) -> String {
  [
    format!("c={}/{}", shell_word(dir), shell_word(id)),
    format!(r#"[ -f "$c.code" ] || flock -w {ASK_WAIT_SECONDS} -s "$c.lock" true 2>/dev/null"#),
    r#"if flock -n -s "$c.lock" true 2>/dev/null; then free=1; else free=0; fi"#.to_owned(),
    format!(r#"if [ -f "$c.code" ]; then {SPEECH_DONE}; elif [ $free = 1 ]; then echo gone; else echo waiting; fi"#),
  ]
  .join("\n")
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
  let start = start_command(&call.id, method, url, body.is_some(), shell.clocks.speech_answer);
  let dir = started_in(&shell.run(&start, body).await?)?;
  let wait = wait_command(&dir, &call.id);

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
