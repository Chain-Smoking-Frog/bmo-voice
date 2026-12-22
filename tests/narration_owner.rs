//! Whom a narration's attachment acts for (`docs/boundary-api.md`, 「Narrating a document」, 「bmo-artifact」): the
//! account or unit of the calling program's environment, named to a stand-in archive by its own header, and a
//! program that names neither refused before anything is asked; and a narration the document already keeps under
//! its name put anew in place of that one.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use super::support::{DataRoot, SettingsText};
use axum::extract::Path;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{post, put};
use axum::{Json, Router};
use bmo_voice::settings::Settings;
use bmo_voice::units::Caller;
use bmo_voice::units::artifact::{Artifact, Kept, NewAttachment, OWNER_ACCOUNT, OWNER_UNIT, Owner};
use serde_json::{Value, json};

/// The owner headers each attachment came with, `Owner-Key` then `Owner-Unit`.
type Heard = Arc<Mutex<Vec<(Option<String>, Option<String>)>>>;

async fn attach(State(heard): State<Heard>, headers: HeaderMap) -> Json<Value> {
  let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(str::to_owned);

  heard.lock().expect("the ledger").push((header("owner-key"), header("owner-unit")));
  Json(json!({ "id": 1, "name": "narration-en.ogg" }))
}

/// The stand-in archive keeps attachment 5 as `narration-ko.ogg`, on the second page of its list.
async fn listed(
  axum::extract::Query(page): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
  match page.get("after").map(String::as_str) {
    None => Json(json!({ "items": [{ "id": 3, "name": "plan.png" }], "more": true })),
    Some("3") => Json(json!({ "items": [{ "id": 5, "name": "narration-ko.ogg" }], "more": false })),
    Some(other) => panic!("no page after {other}"),
  }
}

async fn replaced(Path((document, attachment)): Path<(i64, i64)>, Json(body): Json<Value>) -> Json<Value> {
  assert_eq!((document, attachment), (41, 5));
  assert_eq!(body["role"], "head");
  assert!(body.get("name").is_none(), "{body}");
  Json(json!({ "id": attachment, "name": "narration-ko.ogg" }))
}

/// A data root of this test's own, with settings naming the stand-in archive.
async fn archive() -> (DataRoot, Settings, Heard) {
  let heard = Heard::default();
  let router = Router::new()
    .route("/documents/{id}/attachments", post(attach).get(listed))
    .route("/documents/{id}/attachments/{attachment}", put(replaced))
    .with_state(heard.clone());
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at: SocketAddr = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  let root = DataRoot::new("narration_owner");
  let settings = SettingsText {
    more: &format!("[units.artifact]\naddress = \"http://{at}\"\n"),
    ..SettingsText::default()
  }
  .read(&root.0);

  (root, settings, heard)
}

fn environment(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
  let pairs: Vec<(String, String)> =
    pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();

  move |name| pairs.iter().find(|(held, _)| held == name).map(|(_, value)| value.clone())
}

#[tokio::test]
async fn each_owner_is_named_to_the_archive_by_its_own_header_alone() {
  let (_root, settings, heard) = archive().await;
  let unit = settings.units.artifact.clone().expect("the archive is named");

  for owner in [Owner::Account(7), Owner::Unit(12)] {
    let caller = Caller::new("artifact", &settings, &unit, reqwest::Client::new()).expect("a caller");
    let file = NewAttachment {
      name: "narration-en.ogg",
      media_type: "audio/ogg",
      role: Some("head"),
      content: b"sound",
    };

    Artifact::new(caller, owner).attach(41, &file).await.expect("the archive takes it");
  }

  assert_eq!(
    *heard.lock().expect("the ledger"),
    vec![(Some("7".to_owned()), None), (None, Some("12".to_owned()))]
  );
}

#[tokio::test]
async fn a_narration_the_document_keeps_under_its_name_is_replaced_and_another_attached() {
  let (_root, settings, heard) = archive().await;
  let unit = settings.units.artifact.clone().expect("the archive is named");
  let caller = Caller::new("artifact", &settings, &unit, reqwest::Client::new()).expect("a caller");
  let archive = Artifact::new(caller, Owner::Account(7));
  let file = |name| NewAttachment {
    name,
    media_type: "audio/ogg",
    role: Some("head"),
    content: b"sound",
  };

  let (kept, how) = archive.keep(41, &file("narration-ko.ogg")).await.expect("the archive takes it");
  assert_eq!((kept.id, how), (5, Kept::Replaced));
  assert!(heard.lock().expect("the ledger").is_empty());

  let (_, how) = archive.keep(41, &file("narration-en.ogg")).await.expect("the archive takes it");
  assert_eq!(how, Kept::Attached);
  assert_eq!(heard.lock().expect("the ledger").len(), 1);
}

#[test]
fn a_program_is_read_as_the_account_or_the_unit_its_environment_holds() {
  assert_eq!(Owner::of_program(environment(&[(OWNER_ACCOUNT, "7")])), Ok(Owner::Account(7)));
  assert_eq!(Owner::of_program(environment(&[(OWNER_UNIT, " 12 ")])), Ok(Owner::Unit(12)));
  assert_eq!(
    Owner::of_program(environment(&[(OWNER_ACCOUNT, ""), (OWNER_UNIT, "12")])),
    Ok(Owner::Unit(12))
  );
}

#[test]
fn a_program_naming_neither_both_nor_a_number_is_refused() {
  let neither = Owner::of_program(environment(&[])).expect_err("no owner is refused");
  assert!(neither.contains("acts for no account or unit"), "{neither}");

  let both = Owner::of_program(environment(&[(OWNER_ACCOUNT, "7"), (OWNER_UNIT, "12")]))
    .expect_err("two owners are refused");
  assert!(both.contains("both"), "{both}");

  let word = Owner::of_program(environment(&[(OWNER_UNIT, "sales")])).expect_err("a word is refused");
  assert!(word.contains(OWNER_UNIT), "{word}");
}
