//! What each stage of a line left behind, kept with the synthesis that was spoken from it (docs/store.md,
//! `voice_syntheses`): a row taken in keeps none of it, a record kept reads back whole, an empty list is not the
//! same as a stage that never ran, and none of it reaches the member a caller is answered.

use bmo_voice::script::convert::{Change, Left, Reason, Rule};
use bmo_voice::store::syntheses::{self, Record, SpokenFrom, Taken};
use sea_orm::ConnectionTrait;

use crate::scratch::Scratch;

/// The store of a scratch database of the test's own, migrated to the current schema.
async fn store(scratch: &Scratch) -> sea_orm::DatabaseConnection {
  let db = bmo_voice::store::connect(&scratch.address(), 2).await.expect("the store opens");

  bmo_voice::store::migrate(&db).await.expect("the store migrates");
  db
}

/// A synthesis taken in, on a scratch database kept alive beside it.
async fn taken() -> (syntheses::Row, Scratch) {
  let scratch = Scratch::new().await;
  let db = store(&scratch).await;
  let id = match syntheses::insert(
    &db,
    &syntheses::Asked {
      service: None,
      voice_name: "voice-a",
      text: "브리핑입니다.",
      spoken: None,
      language: "ko",
      emotion: None,
      key: None,
      asked_by: None,
      at: 1,
    },
  )
  .await
  .expect("the synthesis is taken in")
  {
    Taken::New(id) => id,
    Taken::Held(row) => row.id,
  };

  (syntheses::get(&db, id).await.expect("the row reads").expect("the row stands"), scratch)
}

fn change(written: &str, said: &str, rule: Rule) -> Change {
  Change {
    written: written.to_owned(),
    said: said.to_owned(),
    rule,
  }
}

fn left(written: &str, reason: Reason) -> Left {
  Left {
    written: written.to_owned(),
    reason,
  }
}

#[tokio::test]
async fn a_synthesis_taken_in_keeps_no_record_yet() {
  let (row, _scratch) = taken().await;

  assert_eq!(
    row.record,
    Record::default(),
    "every stage stands none until it has run, and none is not an empty list"
  );
}

#[tokio::test]
async fn what_each_stage_gave_reads_back_whole() {
  let (row, scratch) = taken().await;
  let db = store(&scratch).await;

  let record = Record {
    converted: Some("브리핑입니다. 사천사백 이십구번을 엽니다.".to_owned()),
    changed: Some(vec![
      change("#4429를", "사천사백 이십구번을", Rule::Figure),
      change("엽니다", "열립니다", Rule::Name),
    ]),
    left_words: Some(vec![left("VL을", Reason::NoRule), left("42개", Reason::Several)]),
    found: Some("the spoken words hold the word \"VL을\", which holds a Latin letter".to_owned()),
    spoken_from: Some(SpokenFrom::Code),
  };

  syntheses::set_record(&db, row.id, &record).await.expect("the record is kept");
  let kept = syntheses::get(&db, row.id).await.expect("the row reads").expect("the row stands");

  assert_eq!(kept.record, record, "each stage's part reads back as it was kept");
}

#[tokio::test]
async fn a_stage_that_ran_and_had_nothing_to_say_is_kept_apart_from_one_that_never_ran() {
  let (row, scratch) = taken().await;
  let db = store(&scratch).await;

  let record = Record {
    converted: Some("브리핑입니다.".to_owned()),
    changed: Some(vec![]),
    left_words: Some(vec![]),
    found: None,
    spoken_from: Some(SpokenFrom::Code),
  };

  syntheses::set_record(&db, row.id, &record).await.expect("the record is kept");
  let kept = syntheses::get(&db, row.id).await.expect("the row reads").expect("the row stands");

  assert_eq!(kept.record.changed, Some(vec![]), "the conversion ran and changed nothing");
  assert_eq!(
    kept.record.left_words,
    Some(vec![]),
    "and left nothing, which is a line spoken as it stands"
  );
  assert_eq!(kept.record.spoken_from, Some(SpokenFrom::Code));
}

#[tokio::test]
async fn none_of_the_record_reaches_the_member_a_caller_is_answered() {
  let (row, _scratch) = taken().await;
  let answered = serde_json::to_value(row.synthesis()).expect("the member writes");
  let fields = answered.as_object().expect("the member is an object");

  for held in ["converted", "changed", "left_words", "found", "spoken_from"] {
    assert!(!fields.contains_key(held), "the member answers with {held}");
  }
}

#[tokio::test]
async fn a_record_that_does_not_read_refuses_the_row() {
  let (row, scratch) = taken().await;
  let db = store(&scratch).await;

  db.execute_unprepared(&format!(
    r#"UPDATE "voice_syntheses" SET "left_words" = 'not json' WHERE "id" = {}"#,
    row.id
  ))
  .await
  .expect("the column is written past the engine");

  let refused = syntheses::get(&db, row.id).await.expect_err("the row is refused");

  assert!(refused.to_string().contains("left_words"), "{refused}");
}

#[tokio::test]
async fn a_first_sound_is_kept_once_with_what_each_stage_took_and_a_synthesis_that_ended_takes_none() {
  let (row, scratch) = taken().await;
  let db = bmo_voice::store::connect(&scratch.address(), 2).await.expect("the store opens");
  let timings = bmo_voice::wire::SoundTimings {
    read_ms: Some(300),
    convert_ms: Some(90),
    read_device: Some("processor".to_owned()),
    device: Some("card".to_owned()),
    node: Some("node-a".to_owned()),
    ..Default::default()
  };

  assert_eq!((row.sound_at, row.timings.clone()), (None, None));
  assert!(syntheses::set_sounding(&db, row.id, 1_500, &timings).await.expect("the sound is kept"));
  assert!(
    !syntheses::set_sounding(&db, row.id, 2_500, &timings)
      .await
      .expect("a second is refused")
  );

  let kept = syntheses::get(&db, row.id).await.expect("the row reads").expect("the row stands");
  let answered = serde_json::to_value(kept.synthesis()).expect("the member writes");

  assert_eq!((kept.sound_at, kept.timings.as_ref()), (Some(1_500), Some(&timings)));
  assert_eq!(answered["soundAt"], 1_500);
  assert_eq!(answered["timings"]["readMs"], 300);
  assert_eq!(answered["timings"]["readDevice"], "processor");
  assert_eq!(answered["timings"]["device"], "card");

  let (other, other_scratch) = taken().await;
  let other_db = bmo_voice::store::connect(&other_scratch.address(), 2).await.expect("the store opens");

  assert!(syntheses::fail(&other_db, other.id, "it failed").await.expect("it fails"));
  assert!(
    !syntheses::set_sounding(&other_db, other.id, 1, &timings)
      .await
      .expect("an ended one is refused")
  );
}
