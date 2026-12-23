//! What the unit declares to the account service: its own `relations.toml` read, the lines held to the unit's own
//! namespace and to the subjects a declaration may name, the declaration made under its key, asked again while the
//! account service fails and given up where it refuses (`docs/boundary-api.md`, 「Who calls」).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::put;
use bmo_voice::declared::{declare, lines};
use bmo_voice::settings::Settings;
use serde_json::{Value, json};

use super::support::{DataRoot, SettingsText, keep_key};

#[test]
fn every_line_stands_in_the_units_own_namespace_with_a_subject_a_declaration_may_name() {
  let lines = lines().expect("relations.toml reads");

  assert!(!lines.is_empty());

  for line in &lines {
    // What it asks on another's object the account service judges (bmo-app-sdk's docs/attach.md).
    if !line.object.starts_with("voice/") {
      assert_eq!(line.subject, "service:voice", "{}", line.object);
      continue;
    }
    // A line opened to a slot names the slot's facet as its subject.
    if ["common/", "agency/", "receiver/", "approved:"]
      .iter()
      .any(|slot| line.subject.starts_with(slot))
    {
      continue;
    }
    let (namespace, rest) = line.object.split_once('/').expect("an object is <namespace>/<kind>:<id>");
    let (_, id) = rest.split_once(':').expect("an object is <namespace>/<kind>:<id>");
    let subject = line.subject.as_str();
    let service = subject.strip_prefix("service:").is_some_and(|name| !name.is_empty());

    assert_eq!(namespace, "voice", "{}", line.object);
    assert!(!id.is_empty() && !line.why.trim().is_empty(), "{}", line.object);
    assert!(service || ["public:anyone", "user:*", "system:root"].contains(&subject), "{subject}");
    assert!(["viewer", "editor", "act_for"].contains(&line.relation.as_str()), "{}", line.relation);
  }
}

/// Each declaration's bearer, `Caller-Key` and body.
type Declared = Arc<Mutex<Vec<(String, String, Value)>>>;

/// An account service answering each declaration with the next of `statuses`, and 200 past them.
async fn accounts(statuses: Vec<u16>) -> (String, Declared) {
  #[derive(Clone)]
  struct Accounts {
    statuses: Arc<Mutex<std::vec::IntoIter<u16>>>,
    declared: Declared,
  }
  async fn take(
    State(accounts): State<Accounts>,
    headers: HeaderMap,
    Json(body): Json<Value>,
  ) -> (StatusCode, Json<Value>) {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default();
    accounts.declared.lock().expect("the ledger").push((
      header("authorization").to_owned(),
      header("caller-key").to_owned(),
      body,
    ));
    let status = accounts.statuses.lock().expect("the statuses").next().unwrap_or(200);
    (StatusCode::from_u16(status).expect("a status"), Json(json!({})))
  }
  let declared = Declared::default();
  let state = Accounts {
    statuses: Arc::new(Mutex::new(statuses.into_iter())),
    declared: declared.clone(),
  };
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let address = format!("http://{}", listener.local_addr().expect("its address"));
  let router = Router::new().route("/relations/designed", put(take)).with_state(state);
  tokio::spawn(async move { axum::serve(listener, router).await });
  (address, declared)
}

fn settings(root: &Path, address: &str) -> Settings {
  std::fs::write(root.join("env/voice-web.token"), "web-token\n").expect("the token is kept");

  SettingsText {
    web: address,
    web_token: Some("voice-web.token"),
    ..SettingsText::default()
  }
  .read(root)
}

#[tokio::test]
async fn the_unit_declares_its_lines_under_its_key_asking_again_while_the_account_service_fails() {
  let root = DataRoot::new("declared");
  let (address, declared) = accounts(vec![503, 500]).await;
  let settings = settings(&root.0, &address);
  keep_key(&root.0, "voice", "key-voice");

  declare(&settings, Duration::ZERO).await.expect("the third ask is taken");

  let calls = declared.lock().expect("the ledger").clone();
  assert_eq!(calls.len(), 3);
  assert_eq!((calls[2].0.as_str(), calls[2].1.as_str()), ("Bearer web-token", "key-voice"));
  assert_eq!(calls[2].2["relations"].as_array().map(Vec::len), Some(lines().expect("lines").len()));
}

#[tokio::test]
async fn a_refused_declaration_and_a_unit_with_no_key_ask_no_further() {
  let root = DataRoot::new("refused");
  let (address, declared) = accounts(vec![400]).await;
  let settings = settings(&root.0, &address);

  assert!(declare(&settings, Duration::ZERO).await.is_err_and(|why| why.contains("key")));
  assert!(declared.lock().expect("the ledger").is_empty());

  keep_key(&root.0, "voice", "key-voice");

  assert!(declare(&settings, Duration::ZERO).await.is_err_and(|why| why.contains("400")));
  assert_eq!(declared.lock().expect("the ledger").len(), 1);
}
