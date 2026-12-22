//! What tests share: a data root of a test's own, the keys kept in it, and the Python tests' interpreter.

use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};

use bmo_voice::settings::Settings;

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

/// Where no unit answers.
pub(crate) const NOWHERE: &str = "http://[::1]:9";

/// A test's settings file, part by part: as made, a service on no port of its own whose units answer nothing.
pub(crate) struct SettingsText<'a> {
  pub(crate) address: &'a str,
  pub(crate) token_file: &'a str,
  pub(crate) database: &'a str,
  /// Further lines above the tables.
  pub(crate) top: &'a str,
  pub(crate) node: &'a str,
  pub(crate) node_token: Option<&'a str>,
  pub(crate) arbiter: &'a str,
  pub(crate) web: &'a str,
  pub(crate) web_token: Option<&'a str>,
  /// Further tables.
  pub(crate) more: &'a str,
}

impl Default for SettingsText<'_> {
  fn default() -> Self {
    Self {
      address: "http://127.0.0.1:0",
      token_file: "voice.token",
      database: "postgres:///unused",
      top: "",
      node: NOWHERE,
      node_token: None,
      arbiter: NOWHERE,
      web: NOWHERE,
      web_token: None,
      more: "",
    }
  }
}

impl SettingsText<'_> {
  /// Written as `env/voice.toml` of the data root it names, and read as the service reads it.
  pub(crate) fn read(&self, data_root: &Path) -> Settings {
    Settings::read(&self.write(data_root)).expect("the settings read")
  }

  /// Written as `env/voice.toml` of the data root it names.
  pub(crate) fn write(&self, data_root: &Path) -> PathBuf {
    let token =
      |named: Option<&str>| named.map_or_else(String::new, |file| format!("token_file = \"{file}\"\n"));
    let text = format!(
      r#"listen = "127.0.0.1:0"
address = "{}"
token_file = "{}"
database = "{}"
data_root = "{}"
{}
[units.node]
address = "{}"
{}
[units.arbiter]
address = "{}"

[units.web]
address = "{}"
{}
{}"#,
      self.address,
      self.token_file,
      self.database,
      data_root.display(),
      self.top,
      self.node,
      token(self.node_token),
      self.arbiter,
      self.web,
      token(self.web_token),
      self.more,
    );
    let path = data_root.join("env/voice.toml");

    std::fs::create_dir_all(data_root.join("env")).expect("the data root is made");
    std::fs::write(&path, text).expect("the settings are written");

    path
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

/// Links the ONNX runtime the declaration's setup laid (README.md, 「Tests」) to where the running binary looks for
/// its release's.
pub(crate) fn lay_onnx_runtime() {
  static LAID: Once = Once::new();

  LAID.call_once(|| {
    let laid = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/.onnxruntime/libonnxruntime.so");
    let folder = Settings::release_folder().expect("the release folder").join("lib/onnxruntime");
    let making = folder.join(format!("making_{}", std::process::id()));

    std::fs::create_dir_all(&folder).expect("the folder is made");
    std::os::unix::fs::symlink(laid, &making).expect("the runtime is linked");
    std::fs::rename(making, folder.join("libonnxruntime.so")).expect("the runtime is laid");
  });
}

/// The key `unit` calls under, kept where the data root's identity keys stand.
pub(crate) fn keep_key(root: &Path, unit: &str, key: &str) {
  let folder = root.join("env/identity");

  std::fs::create_dir_all(&folder).expect("the folder is made");
  std::fs::write(folder.join(format!("{unit}.token")), key).expect("the key is kept");
}
