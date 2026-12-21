//! The hearing corrections kept as data (`docs/store.md`, `voice_hearing_corrections`): a row is written, listed,
//! written over, counted and removed, by the store and by the routes.

use axum::http::StatusCode;
use bmo_voice::store::hearing_corrections;
use serde_json::{Value, json};

use super::scratch::Scratch;
use super::spoken_words::{call, engine};

#[tokio::test]
async fn a_row_is_counted_and_a_rewrite_keeps_its_count_and_first_moment() {
  let scratch = Scratch::new().await;
  let db = bmo_voice::store::connect(&scratch.address(), 2).await.unwrap();

  bmo_voice::store::migrate(&db).await.unwrap();
  hearing_corrections::set_correction(&db, "Wether", "weather", 5).await.unwrap();
  hearing_corrections::count_hit(&db, "wether", 7).await.unwrap();

  let row = hearing_corrections::set_correction(&db, "WETHER", "whether", 9).await.unwrap();

  assert_eq!(
    (row.heard.as_str(), row.meant.as_str(), row.hit_count, row.created_at, row.last_hit_at),
    ("Wether", "whether", 1, 5, Some(7))
  );
  assert_eq!(hearing_corrections::corrections(&db).await.unwrap(), [row]);
  assert!(hearing_corrections::remove_correction(&db, "wether").await.unwrap());
  assert!(!hearing_corrections::remove_correction(&db, "wether").await.unwrap());
}

fn said(page: &Value) -> Vec<(&str, &str)> {
  page["items"]
    .as_array()
    .unwrap()
    .iter()
    .map(|row| (row["heard"].as_str().unwrap(), row["meant"].as_str().unwrap()))
    .collect()
}

#[tokio::test]
async fn the_routes_write_list_write_over_and_remove_a_row() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let put = async |heard: &str, meant: &str| {
    call(
      &engine,
      "PUT",
      &format!("/hearing-corrections/{heard}"),
      Some(json!({ "meant": meant })),
    )
    .await
  };

  let (status, row) = put("%20ice%20%20cream%20", "  I  scream ").await;
  assert_eq!(status, StatusCode::OK, "{row}");
  assert_eq!((&row["heard"], &row["meant"]), (&json!("ice cream"), &json!("I scream")));
  assert_eq!((&row["hitCount"], &row["lastHitAt"]), (&json!(0), &Value::Null));

  put("beta", "better").await;
  put("Beta", "bettor").await;

  let (_, page) = call(&engine, "GET", "/hearing-corrections?limit=1", None).await;
  assert_eq!((said(&page), &page["more"]), (vec![("beta", "bettor")], &json!(true)));

  let (_, page) = call(&engine, "GET", "/hearing-corrections?after=BETA", None).await;
  assert_eq!((said(&page), &page["more"]), (vec![("ice cream", "I scream")], &json!(false)));

  let long = "a".repeat(65);

  for (heard, meant) in
    [("same", " same "), ("%20", "word"), ("word", " "), ("word", &long), (&long, "word")]
  {
    let (status, refused) = put(heard, meant).await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{heard} {meant}: {refused}");
  }

  assert_eq!(put(&"a".repeat(64), "word").await.0, StatusCode::OK);
  assert_eq!(
    call(&engine, "DELETE", "/hearing-corrections/ICE%20CREAM", None).await.0,
    StatusCode::NO_CONTENT
  );

  let (status, refused) = call(&engine, "DELETE", "/hearing-corrections/ice%20cream", None).await;
  assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
}
