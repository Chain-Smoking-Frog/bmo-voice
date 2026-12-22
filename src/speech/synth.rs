//! What the engine runs on this machine (docs/voice-plan.md, 「The environments」, 「The voice as a tool」): the
//! voice's encoder and transcriber run through its own tool entry, and how long a spoken sound runs.

use std::path::Path;
use std::process::Stdio;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::settings::Settings;

/// The voice's tool entry in the synth folder, which runs the encoder and the transcriber.
const TOOL_ENTRY: &str = "voice-tool.py";

// The process group a tool entry leads, killed whole where this is dropped, so what the entry runs ends with it.
struct Group(libc::pid_t);

impl Drop for Group {
  fn drop(&mut self) {
    // SAFETY: killpg takes no pointer; the group is the one the spawned entry leads.
    unsafe {
      libc::killpg(self.0, libc::SIGKILL);
    }
  }
}

// One entry of the voice's own tool entry run to its end, however long that takes, handed the call as the tool host
// hands it: the entry, its arguments, and a record naming the data root. Dropping the call before it answers ends the
// entry's process and whatever it runs.
async fn call_entry(settings: &Settings, entry: &str, arguments: Value) -> Result<Value, String> {
  let folder = settings.synth_folder().map_err(|why| why.to_string())?;
  let handed = json!({
    "protocol": 1,
    "kind": "call",
    "entry": entry,
    "arguments": arguments,
    "session": { "line": "voice", "capabilities": [], "dataRoot": settings.data_root },
  });
  let mut child = tokio::process::Command::new("python3")
    .arg(folder.join(TOOL_ENTRY))
    .current_dir(&folder)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .process_group(0)
    .spawn()
    .map_err(|why| format!("the voice's tool entry could not be started: {why}"))?;

  let group = Group(
    child
      .id()
      .and_then(|id| libc::pid_t::try_from(id).ok())
      .expect("a child not yet waited for has a process id"),
  );

  if let Some(mut stdin) = child.stdin.take() {
    stdin
      .write_all(handed.to_string().as_bytes())
      .await
      .map_err(|why| format!("the voice's tool entry took no call: {why}"))?;
  }

  let done = child
    .wait_with_output()
    .await
    .map_err(|why| format!("the voice's tool entry failed: {why}"))?;

  // The entry has ended and been reaped, so its group's number is no longer this call's to signal.
  std::mem::forget(group);

  serde_json::from_slice(&done.stdout).map_err(|_| {
    let stderr = String::from_utf8_lossy(&done.stderr);
    let tail = stderr.trim().lines().last().unwrap_or_default().to_owned();

    format!("the voice's {entry} entry gave no answer (exit {:?}): {tail}", done.status.code())
  })
}

/// A wav written out as OGG/Opus by the voice's `voice/encoder` entry, which loads no model.
pub async fn encode(wav: &Path, out: &Path, settings: &Settings) -> Result<(), String> {
  answered(call_entry(settings, "voice/encoder", json!({ "from_wav": wav, "out": out })).await)
}

// An answer's text, a piece a line; a piece that carries no text is refused, naming it.
fn said(answer: &Value) -> Result<Vec<String>, String> {
  answer["content"]
    .as_array()
    .into_iter()
    .flatten()
    .map(|piece| {
      piece["text"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("a piece of the entry's answer carries no `text`: {piece}"))
    })
    .collect()
}

// What a call of the voice's entries came to: done, or its failure as the entry gave it.
fn answered(called: Result<Value, String>) -> Result<(), String> {
  let answer = called?;

  if answer["isError"] != true {
    return Ok(());
  }

  Err(said(&answer)?.join("\n").trim_start_matches("ERROR: ").to_owned())
}

/// How long the Ogg/Opus sound at `path` runs, or why its file does not say.
pub async fn sound_seconds(path: &Path) -> Result<f64, String> {
  let bytes = tokio::fs::read(path)
    .await
    .map_err(|why| format!("{} cannot be read for its length: {why}", path.display()))?;

  ogg_opus_seconds(&bytes)
    .ok_or_else(|| format!("{} is no Ogg/Opus sound whose length reads", path.display()))
}

/// How long an Ogg/Opus sound runs, its pages read by the ogg crate: the last packet's granule position counts 48 kHz
/// samples, less the pre-skip its first packet, the Opus header, names. None for anything that is not one.
pub fn ogg_opus_seconds(bytes: &[u8]) -> Option<f64> {
  let mut packets = ogg::PacketReader::new(std::io::Cursor::new(bytes));
  let head = packets.read_packet().ok()??;

  // The Opus header is the codec's own: its magic, its version, its channel count and then the pre-skip as a
  // little-endian 16-bit count (RFC 7845, section 5.1), which no maintained crate reads apart from a whole decoder.
  if head.data.len() < 12 || &head.data[..8] != b"OpusHead" {
    return None;
  }

  let pre_skip = u16::from_le_bytes([head.data[10], head.data[11]]);
  let mut granule = head.absgp_page();

  while let Ok(Some(packet)) = packets.read_packet() {
    granule = packet.absgp_page();
  }

  let granule = i64::try_from(granule).ok()?;

  Some((granule - i64::from(pre_skip)).max(0) as f64 / 48_000.0)
}

/// Spoken files taken down in one language: what was heard, each file's words in the order given, one to a line.
pub async fn transcribe(language: &str, files: &[String], settings: &Settings) -> Result<String, String> {
  let answer =
    call_entry(settings, "voice/transcriber", json!({ "language": language, "files": files })).await?;

  if answer["isError"] == true {
    return Err(said(&answer)?.join("\n").trim_start_matches("ERROR: ").to_owned());
  }

  let heard = answer["structuredContent"]["heard"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|one| one["heard"].as_str())
    .map(str::to_owned)
    .collect::<Vec<_>>();

  Ok(heard.join("\n"))
}
