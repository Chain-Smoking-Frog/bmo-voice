//! The hearing correction entries (docs/boundary-api.md, 「The hosted tool」): their arguments, a row written, every
//! page of rows said as text, a row taken off, and the engine's refusal said as the call's own.

use std::sync::{Arc, Mutex};

use axum::extract::{Path as RoutePath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use voice_servers_tool::{
  hearing_forget, hearing_learn, hearings_learned, read_forget_arguments, read_learn_arguments,
};

use super::convert::settings_at;

/// The paths the stand-in engine was asked to write and take off.
type Asked = Arc<Mutex<Vec<(String, Value)>>>;

fn row(heard: &str, meant: &str, hits: i64) -> Value {
  json!({ "heard": heard, "meant": meant, "hitCount": hits, "createdAt": 1, "lastHitAt": null })
}

async fn page(Query(query): Query<std::collections::HashMap<String, String>>) -> Json<Value> {
  Json(match query.get("after").map(String::as_str) {
    None => json!({ "items": [row("beta", "better", 2)], "more": true }),
    Some("beta") => json!({ "items": [row("ice cream", "I scream", 0)], "more": false }),
    Some(_) => json!({ "items": [], "more": false }),
  })
}

async fn learn(
  State(asked): State<Asked>,
  RoutePath(heard): RoutePath<String>,
  Json(body): Json<Value>,
) -> Json<Value> {
  asked.lock().unwrap().push((heard.clone(), body.clone()));

  Json(row(&heard, body["meant"].as_str().unwrap(), 0))
}

async fn forget(State(asked): State<Asked>, RoutePath(heard): RoutePath<String>) -> impl IntoResponse {
  if heard != "ice cream" {
    return (
      StatusCode::NOT_FOUND,
      Json(json!({ "code": "not-found", "error": "no row stands for these words" })),
    )
      .into_response();
  }

  asked.lock().unwrap().push((heard, Value::Null));

  StatusCode::NO_CONTENT.into_response()
}

async fn engine() -> (Asked, String) {
  let asked = Asked::default();
  let app = Router::new()
    .route("/hearing-corrections", get(page))
    .route("/hearing-corrections/{heard}", put(learn).delete(forget))
    .with_state(Arc::clone(&asked));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let at = listener.local_addr().unwrap().to_string();

  tokio::spawn(async move { axum::serve(listener, app).await });

  (asked, at)
}

#[test]
fn the_arguments_hold_the_words_of_a_row() {
  for arguments in [json!({ "heard": "a" }), json!({ "heard": " ", "meant": "b" })] {
    let refusal = read_learn_arguments(&arguments).unwrap_err();

    assert!(refusal.contains("what was heard and what was meant"), "{refusal}");
  }

  assert!(read_forget_arguments(&json!({ "heard": " " })).is_err());
  assert!(read_forget_arguments(&json!({ "heard": "a", "meant": "b" })).is_err());
}

#[tokio::test]
async fn a_row_is_written_listed_over_every_page_and_taken_off() {
  let (asked, at) = engine().await;
  let (root, settings) = settings_at("hearing", &at);
  let learning = read_learn_arguments(&json!({ "heard": " ice cream ", "meant": "I scream" })).unwrap();
  let forgetting = |heard: &str| read_forget_arguments(&json!({ "heard": heard })).unwrap();

  assert_eq!(hearing_learn(&settings, &learning).await.plain(), "learned ice cream -> I scream");
  assert_eq!(
    hearings_learned(&settings).await.plain(),
    "beta -> better (hits: 2)\nice cream -> I scream (hits: 0)"
  );
  assert_eq!(hearing_forget(&settings, &forgetting("ice cream")).await.plain(), "forgot ice cream");

  let refused = hearing_forget(&settings, &forgetting("beta")).await;

  assert!(refused.is_error);
  assert!(refused.plain().contains("no row stands"), "{}", refused.plain());
  assert_eq!(
    asked.lock().unwrap().clone(),
    [
      ("ice cream".to_owned(), json!({ "meant": "I scream" })),
      ("ice cream".to_owned(), Value::Null)
    ]
  );

  std::fs::remove_dir_all(&root).unwrap();
}
