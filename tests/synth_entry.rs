//! What the voice's own tool entry and its sounds must give (`docs/boundary-api.md`, 「Syntheses」): an answer whose
//! piece carries no text is refused naming the piece, and a sound whose length does not read is refused naming its
//! file. A call dropped before its answer ends what its entry runs.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bmo_voice::settings::Settings;
use bmo_voice::speech::synth;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

static MADE: AtomicU32 = AtomicU32::new(0);

/// Settings whose synth folder holds a tool entry that answers `answer` to any call.
fn settings_answering(answer: &str) -> (PathBuf, Settings) {
  settings_running(&format!("import json\nprint(json.dumps({answer}))\n"))
}

/// Settings whose synth folder holds `script` as its tool entry.
fn settings_running(script: &str) -> (PathBuf, Settings) {
  let made = MADE.fetch_add(1, Ordering::SeqCst);
  let root = std::env::temp_dir().join(format!("bmo_voice_synth_entry_test_{}_{made}", std::process::id()));
  let synth_folder = root.join("synth");

  std::fs::create_dir_all(root.join("env")).expect("the data root is made");
  std::fs::create_dir_all(&synth_folder).expect("the synth folder is made");
  std::fs::write(synth_folder.join("voice-tool.py"), script).expect("the entry is written");

  let path = root.join("env").join("voice.toml");

  std::fs::write(
    &path,
    format!(
      r#"listen = "127.0.0.1:0"
address = "http://127.0.0.1:0"
token_file = "voice.token"
database = "postgres:///unused"
data_root = "{}"
synth = "{}"

[units.node]
address = "http://[::1]:9"

[units.arbiter]
address = "http://[::1]:9"

[units.web]
address = "http://[::1]:9"
"#,
      root.display(),
      synth_folder.display()
    ),
  )
  .expect("the settings are written");

  (root.clone(), Settings::read(&path).expect("the settings read"))
}

#[tokio::test]
async fn a_failure_whose_piece_carries_no_text_is_refused_naming_the_piece() {
  let (root, settings) = settings_answering(r#"{"isError": True, "content": [{"type": "image"}]}"#);
  let refused = synth::encode(&root.join("a.wav"), &root.join("a.ogg"), &settings)
    .await
    .expect_err("the failure is refused");

  assert!(refused.contains("carries no `text`") && refused.contains("image"), "{refused}");
}

#[tokio::test]
async fn a_failure_with_text_is_told_as_the_entry_gave_it() {
  let (root, settings) = settings_answering(
    r#"{"isError": True, "content": [{"type": "text", "text": "ERROR: the card is gone"}]}"#,
  );
  let refused = synth::encode(&root.join("a.wav"), &root.join("a.ogg"), &settings)
    .await
    .expect_err("the failure is told");

  assert_eq!(refused, "the card is gone");
}

#[tokio::test]
async fn a_sound_whose_length_does_not_read_is_refused_naming_its_file() {
  let root = std::env::temp_dir().join(format!("bmo_voice_sound_test_{}", std::process::id()));

  std::fs::create_dir_all(&root).expect("a folder");

  let missing = root.join("missing.ogg");
  let refused = synth::sound_seconds(&missing).await.expect_err("no file stands");

  assert!(refused.contains(&missing.display().to_string()), "{refused}");

  let not_ogg = root.join("not.ogg");

  std::fs::write(&not_ogg, b"not a sound").expect("a file");

  let refused = synth::sound_seconds(&not_ogg).await.expect_err("no sound is in it");

  assert!(refused.contains(&not_ogg.display().to_string()), "{refused}");
}

#[tokio::test]
async fn a_dropped_call_ends_what_the_entry_runs() {
  let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let port = listener.local_addr().expect("its address").port();
  // The entry's child holds a connection for as long as it lives: it waits on this end, which says nothing.
  let held = format!("import socket; socket.create_connection(('127.0.0.1', {port})).recv(1)");
  let (_, settings) = settings_running(&format!(
    "import subprocess, sys\nsubprocess.run([sys.executable, '-c', \"{held}\"])\n"
  ));
  let mut call = Box::pin(synth::transcribe("ko", &[], &settings));
  let (mut child, _) = tokio::select! {
    answered = &mut call => panic!("the call answered while its entry ran: {answered:?}"),
    accepted = listener.accept() => accepted.expect("the entry's child connects"),
  };

  drop(call);

  let read = tokio::time::timeout(Duration::from_secs(30), child.read(&mut [0; 1]))
    .await
    .expect("the entry's child ends with the dropped call")
    .expect("the connection reads");

  assert_eq!(read, 0);
}
