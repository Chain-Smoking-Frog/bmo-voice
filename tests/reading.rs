//! What the reader works out without torch (`tests/reading.py`), run on the Python tests' own interpreter
//! (docs/voice-plan.md, 「The reader」).

use std::path::PathBuf;
use std::process::Command;

use super::support::voice_python;

#[test]
fn a_line_is_cut_breathed_given_turns_carried_and_opened_as_the_reader_reads_it() {
  let python = voice_python();
  let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/reading.py");
  let ran = Command::new(&python)
    .arg(&script)
    .output()
    .unwrap_or_else(|why| panic!("the Python tests' interpreter {} does not run: {why}", python.display()));

  assert!(
    ran.status.success(),
    "the reading is not as it should be:\n{}{}",
    String::from_utf8_lossy(&ran.stdout),
    String::from_utf8_lossy(&ran.stderr)
  );
}
