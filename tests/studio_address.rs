//! Where the script studio listens (`docs/script-studio.md`, 「Access and service」): the port its environment names,
//! else the settings' `[studio]` port, else 3214; `script-studio address` prints that address from the same settings,
//! which the deployment's health asks the studio at.

use std::path::{Path, PathBuf};
use std::process::Command;

use bmo_voice::settings::SETTINGS_VARIABLE;

use super::support::{DataRoot, SettingsText};

/// Settings of `root` holding `studio`, the `[studio]` table's lines.
fn settings_in(root: &DataRoot, studio: &str) -> PathBuf {
  SettingsText {
    more: &format!("[studio]\n{studio}\n"),
    ..SettingsText::default()
  }
  .write(&root.0)
}

fn address_by(settings: &Path, named_port: Option<&str>) -> String {
  let mut command = Command::new(env!("CARGO_BIN_EXE_script-studio"));
  command
    .arg("address")
    .env(SETTINGS_VARIABLE, settings)
    .env_remove("BMO_VOICE_STUDIO_PORT");
  if let Some(port) = named_port {
    command.env("BMO_VOICE_STUDIO_PORT", port);
  }
  let ran = command.output().expect("the studio's binary runs");
  assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
  String::from_utf8(ran.stdout).expect("the address is text")
}

#[test]
fn the_studios_address_is_the_port_its_settings_name() {
  let root = DataRoot::new("studio_address_test");

  let settings = settings_in(&root, "port = 4321");
  assert_eq!(address_by(&settings, None), "http://127.0.0.1:4321\n");
  assert_eq!(address_by(&settings, Some("5000")), "http://127.0.0.1:5000\n");
  let settings = settings_in(&root, "");
  assert_eq!(address_by(&settings, None), "http://127.0.0.1:3214\n");
}
