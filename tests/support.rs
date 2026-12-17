//! What tests share: a data root of a test's own, the keys kept in it, and the Python tests' interpreter.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static MADE: AtomicU32 = AtomicU32::new(0);

/// A data root of this test's own, with its `env/` made, removed when the test ends.
pub(crate) struct DataRoot(pub(crate) PathBuf);

impl DataRoot {
  pub(crate) fn new(name: &str) -> Self {
    let made = MADE.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("bmo_voice_{name}_{}_{made}", std::process::id()));

    std::fs::create_dir_all(root.join("env")).expect("the data root is made");

    Self(root)
  }
}

impl Drop for DataRoot {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// The Python tests' own interpreter: the one `BMO_VOICE_PYTHON` names, else `tests/.venv`, which the declaration's
/// setup makes from `tests/python-requirements.txt` (README.md, 「Tests」).
pub(crate) fn voice_python() -> PathBuf {
  match std::env::var_os("BMO_VOICE_PYTHON") {
    Some(named) => PathBuf::from(named),
    None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/.venv/bin/python"),
  }
}

/// The key `unit` calls under, kept where the data root's identity keys stand.
pub(crate) fn keep_key(root: &Path, unit: &str, key: &str) {
  let folder = root.join("env/identity");

  std::fs::create_dir_all(&folder).expect("the folder is made");
  std::fs::write(folder.join(format!("{unit}.token")), key).expect("the key is kept");
}
