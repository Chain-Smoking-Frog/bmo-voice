//! The speech server (`tests/speech_server.py`), run on the Python tests' own interpreter as the mouth's tests are
//! (docs/voice-plan.md, 「The speech server」).

use std::path::PathBuf;
use std::process::Command;

use super::mouth_long_line::voice_python;

#[test]
fn the_speech_server_speaks_an_installed_voice_under_its_token_on_a_free_card_or_the_processor() {
  let python = voice_python();
  let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/speech_server.py");
  let ran = Command::new(&python)
    .arg(&script)
    .output()
    .unwrap_or_else(|why| panic!("the Python tests' interpreter {} does not run: {why}", python.display()));

  assert!(
    ran.status.success(),
    "the speech server is not as it should be:\n{}{}",
    String::from_utf8_lossy(&ran.stdout),
    String::from_utf8_lossy(&ran.stderr)
  );
}
