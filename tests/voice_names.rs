//! The voice name table kept as data (`docs/voice-plan.md`, 「How names are said」): each seed is given once and an
//! owner's row or removal outlasts a restart, an install that already held rows starts its record of seeds from the
//! names it was given, and the routes list, set and remove rows and show what the conversion makes of a line.

use axum::http::StatusCode;
use bmo_voice::store::migration::{BASELINE, MIGRATIONS_TABLE, NAME_SEEDS, STAGES};
use bmo_voice::store::voices::{self, VoiceName};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use serde_json::json;

use super::scratch::Scratch;
use super::spoken_words::{call, engine};

const NAME_SEEDS_SQL: &str = include_str!("../src/store/migration/name_seeds.sql");

fn seed(written: &str, ko: &str) -> VoiceName {
  VoiceName {
    written: written.to_owned(),
    ko: ko.to_owned(),
    en: String::new(),
  }
}

async fn store(scratch: &Scratch) -> DatabaseConnection {
  let db = bmo_voice::store::connect(&scratch.address(), 2).await.unwrap();

  bmo_voice::store::migrate(&db).await.unwrap();

  db
}

async fn names(db: &DatabaseConnection) -> Vec<(String, String)> {
  voices::said_names(db)
    .await
    .unwrap()
    .into_iter()
    .map(|name| (name.written, name.ko))
    .collect()
}

fn held<'a>(names: &'a [(String, String)], written: &str) -> Option<&'a str> {
  names
    .iter()
    .find(|(spelled, _)| spelled.eq_ignore_ascii_case(written))
    .map(|(_, ko)| ko.as_str())
}

#[test]
fn the_seed_gives_the_platform_and_the_owner_their_readings() {
  let seeds = voices::seeds();
  let said = |written: &str| seeds.iter().find(|row| row.written == written).cloned();

  assert_eq!(said("BMO").map(|row| (row.ko, row.en)), Some(("비모".to_owned(), "Beemo".to_owned())));
  assert_eq!(said("ahas").map(|row| (row.ko, row.en)), Some(("하스".to_owned(), String::new())));
}

#[tokio::test]
async fn a_table_that_stands_is_given_the_seeds_it_lacks_and_nothing_it_holds_is_changed() {
  let scratch = Scratch::new().await;
  let db = store(&scratch).await;

  db.execute_unprepared(
    r#"INSERT INTO "voice_names" ("written", "ko", "en", "set_at") VALUES ('BMO', '비엠오', '', 1), ('own', '오운', '', 1)"#,
  )
  .await
  .unwrap();

  let given = voices::seed_names(&db, &[seed("BMO", "비모"), seed("Nuxt", "넉스트")], 5)
    .await
    .unwrap();
  let table = names(&db).await;

  assert_eq!(given, 1, "only the seed with no row is given");
  assert_eq!(held(&table, "BMO"), Some("비엠오"), "the owner's row wins over the seed");
  assert_eq!(held(&table, "Nuxt"), Some("넉스트"));
  assert_eq!(held(&table, "own"), Some("오운"));
}

#[tokio::test]
async fn a_seed_the_owner_removed_is_not_given_again_and_a_seed_is_given_once() {
  let scratch = Scratch::new().await;
  let db = store(&scratch).await;
  let seeds = [seed("Nuxt", "넉스트"), seed("git", "깃")];

  assert_eq!(voices::seed_names(&db, &seeds, 1).await.unwrap(), 2);
  assert!(voices::remove_name(&db, "nuxt").await.unwrap(), "the row is matched whatever its case");
  assert_eq!(voices::seed_names(&db, &seeds, 2).await.unwrap(), 0, "a restart gives nothing back");
  assert_eq!(held(&names(&db).await, "Nuxt"), None);

  voices::set_name(&db, &seed("git", "기트"), 3).await.unwrap();

  assert_eq!(voices::seed_names(&db, &seeds, 4).await.unwrap(), 0);
  assert_eq!(held(&names(&db).await, "git"), Some("기트"), "a row the owner changed is kept");
}

// A database laid as the release before the seed record left it: the baseline and the stages, no record of seeds.
async fn before_the_record(scratch: &Scratch) -> DatabaseConnection {
  let db = bmo_voice::store::connect(&scratch.address(), 2).await.unwrap();

  db.execute_unprepared(include_str!("../src/store/migration/baseline.sql"))
    .await
    .unwrap();
  db.execute_unprepared(include_str!("../src/store/migration/stages.sql")).await.unwrap();
  db.execute_unprepared(&format!(
    r#"CREATE TABLE "{MIGRATIONS_TABLE}" ("version" varchar PRIMARY KEY, "applied_at" bigint NOT NULL);
       INSERT INTO "{MIGRATIONS_TABLE}" VALUES ('{BASELINE}', 1), ('{STAGES}', 1)"#
  ))
  .await
  .unwrap();

  db
}

async fn recorded(db: &DatabaseConnection) -> Vec<String> {
  db.query_all(Statement::from_string(
    DbBackend::Postgres,
    r#"SELECT "written"::text AS written FROM "voice_name_seeds" ORDER BY 1"#.to_owned(),
  ))
  .await
  .unwrap()
  .iter()
  .map(|row| row.try_get("", "written").unwrap())
  .collect()
}

#[tokio::test]
async fn an_install_that_held_names_starts_its_record_from_the_seeds_it_was_given() {
  let scratch = Scratch::new().await;
  let db = before_the_record(&scratch).await;

  db.execute_unprepared(
    r#"INSERT INTO "voice_names" ("written", "ko", "en", "set_at") VALUES ('git', '깃', '', 1)"#,
  )
  .await
  .unwrap();
  bmo_voice::store::migration::up(&db).await.unwrap();

  assert!(
    recorded(&db).await.contains(&"Nuxt".to_owned()),
    "a seed of the first release is recorded"
  );
  assert_eq!(
    voices::seed_names(&db, &voices::seeds(), 9).await.unwrap(),
    2,
    "only BMO and ahas are new"
  );
  assert_eq!(held(&names(&db).await, "Nuxt"), None, "a seed the owner had removed stays removed");
}

#[tokio::test]
async fn an_install_with_no_names_records_no_seed() {
  let scratch = Scratch::new().await;
  let db = before_the_record(&scratch).await;

  db.execute_unprepared(NAME_SEEDS_SQL).await.unwrap();

  assert!(recorded(&db).await.is_empty());
  assert!(NAME_SEEDS.contains("name_seeds"));
  assert_eq!(
    voices::seed_names(&db, &voices::seeds(), 9).await.unwrap(),
    voices::seeds().len() as u64
  );
}

#[tokio::test]
async fn the_routes_list_set_and_remove_a_row_by_the_rules_the_script_holds() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  let (status, row) = call(&engine, "PUT", "/voice-names/Qwen", Some(json!({ "ko": "큐웬" }))).await;
  assert_eq!(status, StatusCode::OK, "{row}");
  assert_eq!(row, json!({ "written": "Qwen", "ko": "큐웬", "en": "" }));

  let (status, row) =
    call(&engine, "PUT", "/voice-names/qwen", Some(json!({ "ko": "퀜", "en": "Kwen" }))).await;
  assert_eq!(status, StatusCode::OK, "{row}");
  assert_eq!(
    row,
    json!({ "written": "Qwen", "ko": "퀜", "en": "Kwen" }),
    "a row is written over whatever its case"
  );

  let (status, page) = call(&engine, "GET", "/voice-names", None).await;
  assert_eq!(status, StatusCode::OK, "{page}");
  assert_eq!(
    page,
    json!({ "items": [{ "written": "Qwen", "ko": "퀜", "en": "Kwen" }], "more": false })
  );

  for (body, said) in [
    (json!({ "ko": "Qwen" }), "roman letters"),
    (json!({ "ko": "퀜", "en": "퀜" }), "without Hangul"),
    (json!({}), "no reading in either language"),
  ] {
    let (status, refused) = call(&engine, "PUT", "/voice-names/Other", Some(body)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["code"], "refused-reading");
    assert!(refused["error"].as_str().unwrap().contains(said), "{refused}");
  }

  assert_eq!(call(&engine, "DELETE", "/voice-names/QWEN", None).await.0, StatusCode::NO_CONTENT);

  let (status, refused) = call(&engine, "DELETE", "/voice-names/Qwen", None).await;
  assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");

  let (_, page) = call(&engine, "GET", "/voice-names", None).await;
  assert_eq!(page["items"], json!([]));
}

#[tokio::test]
async fn the_list_is_paged_by_spelling() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  for written in ["alpha", "beta", "gamma"] {
    call(&engine, "PUT", &format!("/voice-names/{written}"), Some(json!({ "ko": "가" }))).await;
  }

  let (_, page) = call(&engine, "GET", "/voice-names?limit=2", None).await;
  assert_eq!(page["more"], true);
  assert_eq!(page["items"].as_array().unwrap().len(), 2);

  let (_, page) = call(&engine, "GET", "/voice-names?after=beta", None).await;
  assert_eq!(page, json!({ "items": [{ "written": "gamma", "ko": "가", "en": "" }], "more": false }));
}

#[tokio::test]
async fn the_conversion_route_shows_what_is_changed_what_is_left_and_what_would_be_said() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  call(&engine, "PUT", "/voice-names/BMO", Some(json!({ "ko": "비모", "en": "Beemo" }))).await;

  let line = "BMO가 PR을 올렸고 Qwen 모델을 썼어요";
  let (status, made) = call(&engine, "POST", "/spoken-conversions", Some(json!({ "text": line }))).await;

  assert_eq!(status, StatusCode::OK, "{made}");
  assert_eq!(made["language"], "ko");
  assert_eq!(made["converted"], "비모가 피알을 올렸고 Qwen 모델을 썼어요");
  assert_eq!(
    made["spoken"], made["converted"],
    "no spoken words given: the conversion's own are said"
  );
  assert_eq!(made["left"], json!([{ "written": "Qwen", "reason": "no_rule" }]));
  assert!(
    made["changed"]
      .as_array()
      .unwrap()
      .iter()
      .any(|change| change["written"] == "PR" && change["rule"] == "letters")
  );
  assert!(made["found"].as_str().is_some_and(|found| found.contains("Qwen")), "{made}");

  let (status, again) = call(
    &engine,
    "POST",
    "/spoken-conversions",
    Some(json!({ "text": line, "spoken": "비모가 피알을 올렸고 퀜 모델을 썼어요" })),
  )
  .await;

  assert_eq!(status, StatusCode::OK, "{again}");
  assert_eq!(again["spoken"], "비모가 피알을 올렸고 퀜 모델을 썼어요");

  let (status, refused) = call(
    &engine,
    "POST",
    "/spoken-conversions",
    Some(json!({ "text": line, "spoken": "비엠오가 피알을 올렸고 퀜 모델을 썼어요" })),
  )
  .await;

  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
  assert_eq!(refused["code"], "unconverted-run");

  let (status, refused) =
    call(&engine, "POST", "/spoken-conversions", Some(json!({ "text": line, "language": "fr" }))).await;
  assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
}
