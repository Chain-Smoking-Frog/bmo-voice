//! The hearing corrections kept as data (`docs/store.md`, `voice_hearing_corrections`): a row is written, listed,
//! written over, counted and removed, by the store and by the routes.

use axum::http::StatusCode;
use bmo_voice::speech::correction::corrected;
use bmo_voice::store::hearing_corrections;
use bmo_voice::wire::HearingCorrection;
use serde_json::{Value, json};

use super::scratch::Scratch;
use super::speaker_hearing;
use super::spoken_words::{call, engine};
use super::voiceprints::{send, sound};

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

fn rows_of(rows: &[(&str, &str)]) -> Vec<HearingCorrection> {
  rows
    .iter()
    .map(|(heard, meant)| HearingCorrection {
      heard: (*heard).to_owned(),
      meant: (*meant).to_owned(),
      hit_count: 0,
      created_at: 0,
      last_hit_at: None,
    })
    .collect()
}

fn put_right(rows: &[(&str, &str)], text: &str) -> String {
  corrected(text, &rows_of(rows)).unwrap().0
}

#[test]
fn a_row_that_changed_a_hearing_is_named_once_and_one_that_changed_nothing_not_at_all() {
  let rows = rows_of(&[("wether", "weather"), ("iphone", "iPhone")]);
  let (_, hit) = corrected("wether wether iPhone", &rows).unwrap();

  assert_eq!(Vec::from_iter(hit), ["wether"]);
}

#[test]
fn a_particle_on_a_corrected_word_is_kept_and_fitted_to_the_new_word() {
  assert_eq!(put_right(&[("바담", "바람")], "바담이 분다"), "바람이 분다");
  assert_eq!(put_right(&[("바담", "바다")], "바담을 봐, 바담은"), "바다를 봐, 바다는");
  assert_eq!(put_right(&[("수바", "수박")], "수바를 먹자"), "수박을 먹자");
}

#[test]
fn a_row_matches_only_where_a_word_begins_whatever_its_case_and_spacing() {
  let rows = [("wether", "weather"), ("ice", "eyes"), ("ice cream", "I scream")];

  assert_eq!(put_right(&rows, "Wether, (wether) nowether"), "weather, (weather) nowether");
  assert_eq!(put_right(&rows, "ICE\n  Cream and ice"), "I scream and eyes");
  assert_eq!(put_right(&[("바담", "바다")], "새바담"), "새바담");
  assert_eq!(put_right(&[], "wether 바담"), "wether 바담");
}

#[test]
fn what_is_written_in_is_not_corrected_again() {
  assert_eq!(put_right(&[("one", "two"), ("two", "three")], "one two"), "two three");
}

// The known risk: a word that was heard right is rewritten too while a row is keyed to it or to how it begins.
#[test]
fn a_word_heard_right_is_rewritten_while_a_row_is_keyed_to_it_or_its_beginning() {
  assert_eq!(put_right(&[("beta", "better")], "the beta betamax"), "the better bettermax");
}

#[tokio::test]
async fn every_hearing_is_put_right_by_the_table_as_it_stands_and_the_row_counted_once() {
  let scratch = Scratch::new().await;
  let speaker_hearing::Hearing { engine, .. } = speaker_hearing::engine(&scratch, None, false).await;
  let hear = async || send(&engine, "POST", "/hearings", sound(3.0, 16_000).0).await;
  let row = async || call(&engine, "GET", "/hearing-corrections", None).await.1["items"][0].clone();
  let (status, _) =
    call(&engine, "PUT", "/hearing-corrections/heard", Some(json!({ "meant": "herd" }))).await;

  assert_eq!(status, StatusCode::OK);

  let (status, answer) = hear().await;
  assert_eq!((status, &answer["text"]), (StatusCode::OK, &json!("herd")), "{answer}");

  let counted = row().await;
  assert_eq!(counted["hitCount"], 1);
  assert!(counted["lastHitAt"].is_i64(), "{counted}");

  call(&engine, "DELETE", "/hearing-corrections/heard", None).await;
  assert_eq!(hear().await.1["text"], "heard");
}
