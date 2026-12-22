//! The speech server (`tests/speech_server.py`), run on the Python tests' own interpreter (docs/voice-plan.md,
//! 「The speech server」), one test to each of its groups of cases.

use std::path::PathBuf;
use std::process::Command;

use super::support::voice_python;

fn holds(group: &str) {
  let python = voice_python();
  let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/speech_server.py");
  let ran =
    Command::new(&python).arg(&script).arg(group).output().unwrap_or_else(|why| {
      panic!("the Python tests' interpreter {} does not run: {why}", python.display())
    });

  assert!(
    ran.status.success(),
    "the speech server is not as it should be:\n{}{}",
    String::from_utf8_lossy(&ran.stdout),
    String::from_utf8_lossy(&ran.stderr)
  );
}

#[test]
fn the_speech_server_speaks_an_installed_voice_under_its_token() {
  holds("speaking");
}

#[test]
fn the_speech_server_speaks_a_reading_voice() {
  holds("reading");
}

#[test]
fn the_speech_server_speaks_on_a_free_card_or_the_processor() {
  holds("card");
}

#[test]
fn the_speech_server_hears_utterances() {
  holds("hearing");
}
