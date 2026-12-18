//! The voice's calls of other units under its own key (`docs/boundary-api.md`, 「Who calls」): the key first, the
//! same call once more with the unit's token where the key is refused, and the token alone where no key stands or
//! the route judges what the call itself carries; in the service, its client, its scripts and its install steps.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Json;
use bmo_voice::client::VoiceClient;
use bmo_voice::settings::Settings;
use bmo_voice::units::Caller;
use bmo_voice::units::web::Web;
use bmo_voice::wire::PageQuery;
use reqwest::Method;
use serde_json::{Value, json};

use super::support::{DataRoot, keep_key};

/// Each call as the stand-in heard it: its bearer and its `Caller-Key`, either empty where absent.
type Heard = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Clone, Default)]
struct Stand {
  heard: Heard,
  refuses: Arc<Mutex<bool>>,
}

async fn any(State(stand): State<Stand>, request: Request) -> (StatusCode, Json<Value>) {
  let header = |name: &str| {
    let value = request.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or_default();
    value.trim_start_matches("Bearer ").to_owned()
  };
  let (bearer, caller_key) = (header("authorization"), header("caller-key"));
  let keyed = bearer == "key-voice" || caller_key == "key-voice";
  stand.heard.lock().expect("the ledger").push((bearer, caller_key));

  if keyed && *stand.refuses.lock().expect("refuses") {
    return (StatusCode::FORBIDDEN, Json(json!({ "error": "not allowed" })));
  }

  (StatusCode::OK, Json(json!({ "items": [], "more": false, "holds": true })))
}

/// A unit standing in for every unit the voice calls, and the data root naming it, its token kept.
async fn stood(name: &str) -> (Stand, String, DataRoot) {
  let stand = Stand::default();
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));
  let router = Router::new().fallback(any).with_state(stand.clone());
  tokio::spawn(async move { axum::serve(listener, router).await });

  let root = DataRoot::new(name);
  std::fs::write(root.0.join("env/unit.token"), "a-unit-token\n").expect("the token is kept");

  (stand, address, root)
}

fn settings(root: &DataRoot, address: &str) -> Settings {
  let path = root.0.join("env/voice.toml");

  std::fs::write(
    &path,
    format!(
      r#"listen = "127.0.0.1:0"
address = "{address}"
token_file = "unit.token"
database = "postgres:///unused"
data_root = "{}"

[units.node]
address = "{address}"
token_file = "unit.token"

[units.arbiter]
address = "{address}"

[units.web]
address = "{address}"
token_file = "unit.token"
"#,
      root.0.display()
    ),
  )
  .expect("the settings are written");

  Settings::read(&path).expect("the settings read")
}

fn taken(stand: &Stand) -> Vec<(String, String)> {
  std::mem::take(&mut *stand.heard.lock().expect("the ledger"))
}

fn sent(bearer: &str, caller_key: &str) -> (String, String) {
  (bearer.to_owned(), caller_key.to_owned())
}

#[tokio::test]
async fn a_call_of_a_unit_carries_the_key_first_and_the_token_where_it_is_refused() {
  let (stand, address, root) = stood("retry_unit").await;
  let settings = settings(&root, &address);
  let caller =
    Caller::new("node", &settings, &settings.units.node, reqwest::Client::new()).expect("a caller");
  let call = async || {
    caller.send(caller.request(Method::GET, &["nodes"])).await.expect("an answer");
    taken(&stand)
  };

  assert_eq!(call().await, [sent("a-unit-token", "")], "with no key");
  keep_key(&root.0, "voice", "key-voice");
  assert_eq!(call().await, [sent("key-voice", "")]);
  *stand.refuses.lock().expect("refuses") = true;
  assert_eq!(call().await, [sent("key-voice", ""), sent("a-unit-token", "")], "refused");
}

#[tokio::test]
async fn the_account_service_is_called_beside_its_token_and_a_sign_in_with_the_token_alone() {
  let (stand, address, root) = stood("retry_web").await;
  let settings = settings(&root, &address);
  let web =
    Web::new(Caller::new("web", &settings, &settings.units.web, reqwest::Client::new()).expect("a caller"));
  keep_key(&root.0, "voice", "key-voice");

  assert!(web.caller_holds("key-other", "viewer", "voice/route:voices").await.expect("a verdict"));
  assert_eq!(taken(&stand), [sent("a-unit-token", "key-voice")]);
  *stand.refuses.lock().expect("refuses") = true;
  assert!(web.caller_holds("key-other", "viewer", "voice/route:voices").await.expect("a verdict"));
  assert_eq!(taken(&stand), [sent("a-unit-token", "key-voice"), sent("a-unit-token", "")]);

  web.signs_in("tester", "a password").await.expect("an answer");
  assert_eq!(taken(&stand), [sent("a-unit-token", "")]);
}

#[tokio::test]
async fn the_client_carries_a_key_first_and_its_token_where_it_is_refused() {
  let (stand, address, _root) = stood("retry_client").await;
  let client = VoiceClient::new(&address, Some("a-voice-token".to_owned()))
    .expect("a client")
    .keyed(Some("key-voice".to_owned()));
  let call = async || {
    client.voices(&PageQuery::default()).await.expect("a page");
    taken(&stand)
  };

  assert_eq!(call().await, [sent("key-voice", "")]);
  *stand.refuses.lock().expect("refuses") = true;
  assert_eq!(call().await, [sent("key-voice", ""), sent("a-voice-token", "")]);
}

/// The script or install step's own call, run by `program` from the repository's top as they run it.
async fn run(program: &str, code: &str, settings: &std::path::Path, root: &DataRoot) {
  let ran = tokio::process::Command::new(program)
    .args([if program == "bun" { "-e" } else { "-c" }, code])
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .env("BMO_VOICE_SETTINGS", settings)
    .env("BMO_DATA_DIR", &root.0)
    .kill_on_drop(true)
    .output()
    .await
    .expect("the program runs");

  assert!(ran.status.success(), "{program}: {}", String::from_utf8_lossy(&ran.stderr));
}

#[tokio::test]
async fn the_node_script_and_the_install_steps_carry_the_key_first_and_the_token_where_it_is_refused() {
  let (stand, address, root) = stood("retry_scripts").await;
  settings(&root, &address);
  let settings = root.0.join("env/voice.toml");
  keep_key(&root.0, "voice", "key-voice");
  std::fs::set_permissions(
    root.0.join("env/identity/voice.token"),
    std::os::unix::fs::PermissionsExt::from_mode(0o600),
  )
  .expect("the key is private");
  let script =
    r#"const { nodeTarget } = await import("./scripts/lib/node.ts"); await nodeTarget("tester");"#;
  let step = format!(
    "import sys\nsys.path.insert(0, 'scripts/lib')\nfrom keyed import opened\nopened('{address}/cluster', 'a-unit-token')\n"
  );

  for (program, code) in [("bun", script), ("python3", step.as_str())] {
    *stand.refuses.lock().expect("refuses") = false;
    run(program, code, &settings, &root).await;
    assert_eq!(taken(&stand), [sent("key-voice", "")], "{program}");
    *stand.refuses.lock().expect("refuses") = true;
    run(program, code, &settings, &root).await;
    assert_eq!(taken(&stand), [sent("key-voice", ""), sent("a-unit-token", "")], "{program} refused");
  }
}
