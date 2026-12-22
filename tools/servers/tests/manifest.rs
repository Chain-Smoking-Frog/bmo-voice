//! The tool's manifest held to the executable and the deployment (bmo-pocket's `docs/api.md`, 「The manifest」;
//! docs/boundary-api.md, 「The hosted tool」): its eight entries the ones the executable answers, each under its
//! capability alone, and the deployment placing what the manifest names.

use std::path::{Path, PathBuf};

use voice_servers_tool::{
  CONVERT_ENTRY, ENTRY, FORGET_ENTRY, GENERATE_ENTRY, LEARN_ENTRY, LEARNED_ENTRY, READING_ENTRY,
  SOUND_ENTRY,
};

fn folder() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn toml_of(path: &Path) -> toml::Value {
  toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn text<'a>(value: &'a toml::Value, path: &[&str]) -> &'a str {
  path.iter().fold(value, |at, key| &at[*key]).as_str().unwrap()
}

fn words(value: &toml::Value) -> Vec<&str> {
  value.as_array().unwrap().iter().map(|word| word.as_str().unwrap()).collect()
}

fn entry<'a>(manifest: &'a toml::Value, full_name: &str) -> &'a toml::Value {
  manifest["entry"]
    .as_array()
    .unwrap()
    .iter()
    .find(|entry| format!("{}/{}", text(entry, &["namespace"]), text(entry, &["name"])) == full_name)
    .unwrap_or_else(|| panic!("the manifest declares {full_name}"))
}

// "its eight entries are the ones the executable answers, the sound a worker reaches under room.send and every other
// under room.tools, none with a grant or a system declared"
#[test]
fn its_entries_are_the_ones_the_executable_answers() {
  let manifest = toml_of(&folder().join("tool.toml"));
  let entries = manifest["entry"].as_array().unwrap();
  let answered = [
    (ENTRY, "room.tools"),
    (GENERATE_ENTRY, "room.tools"),
    (CONVERT_ENTRY, "room.tools"),
    (READING_ENTRY, "room.tools"),
    (LEARN_ENTRY, "room.tools"),
    (LEARNED_ENTRY, "room.tools"),
    (FORGET_ENTRY, "room.tools"),
    (SOUND_ENTRY, "room.send"),
  ];

  assert_eq!(entries.len(), answered.len(), "{entries:?}");

  for (name, capability) in answered {
    let entry = entry(&manifest, name);

    assert_eq!(words(&entry["capabilities"]), [capability], "{name}");
    assert!(entry.get("grant").is_none(), "{name}");
    assert!(entry.get("system").is_none(), "{name}");
  }
}

// "the workspace lists the crate, the release builds its binary, and the deployment places the binary, the
// manifest and every entry's schema before the flip for this service, allowing every capability an entry asks for"
#[test]
fn the_deployment_places_what_the_manifest_names() {
  let manifest = toml_of(&folder().join("tool.toml"));
  let crate_manifest = toml_of(&folder().join("Cargo.toml"));
  let binary = text(&crate_manifest["bin"][0], &["name"]);
  let workspace = toml_of(&folder().join("../../Cargo.toml"));
  let declaration = toml_of(&folder().join("../../testbed.toml"));
  let steps = declaration["deploy"]["step"].as_array().unwrap();
  let step = steps
    .iter()
    .find(|step| text(step, &["command"]).contains("tools/servers/.placed"))
    .expect("a step places the tool");
  let command = text(step, &["command"]);

  assert!(words(&workspace["workspace"]["members"]).contains(&"tools/servers"));
  assert_eq!(text(step, &["phase"]), "before-flip");
  assert!(words(&declaration["build"]["binaries"]).contains(&binary));
  assert!(command.contains(&format!("bin/{binary} ")), "{command}");
  assert!(command.contains("tools/servers/tool.toml "), "{command}");
  assert!(command.contains("--placed --service voice"), "{command}");

  for entry in manifest["entry"].as_array().unwrap() {
    let input = text(entry, &["input"]);

    assert!(command.contains(&format!("tools/servers/{input} ")), "{command}");

    for capability in words(&entry["capabilities"]) {
      assert!(command.contains(&format!("--allow {capability}")), "{command}");
    }
  }
}
