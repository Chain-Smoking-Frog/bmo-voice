//! The spoken words (`docs/boundary-api.md`, 「The spoken words」, 「How the engine derives the spoken words」): every
//! line is converted by code before anything else is done with it, and a line its caller gave no spoken words is spoken
//! with its converted words as they stand, no model asked and nothing waited on: the words the conversion left and what
//! the check finds in them are kept with the row, which also keeps where its words came from; a line an earlier process
//! left is converted again as it is taken up, and a line whose name table does not answer is converted again, asked again
//! as the policy paces it, until it is or its tries are spent; a caller's own `spoken` is held to the check against the
//! converted line, so a word the table settles cannot be spoken over, and is refused naming the first word that fails,
//! never mended.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bmo_voice::context::{Clocks, Context, Retries};
use bmo_voice::events::Events;
use bmo_voice::http::{Served, router};
use bmo_voice::script::convert::{self, Change, Left, Reason, Rule};
use bmo_voice::script::figures::testing::read_run_in;
use bmo_voice::script::reading::Language;
use bmo_voice::script::unconverted::unconverted;
use bmo_voice::script::words::{VOICE_SCRIPT, VoiceScript, fill};
use bmo_voice::settings::Settings;
use bmo_voice::speech::spoken::{self, Unspeakable};
use bmo_voice::units::Units;
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use sqlx::postgres::PgConnection;
use sqlx::{Connection, Executor, Row};
use tower::ServiceExt;

use super::scratch::{Scratch, address_of};

const TOKEN: &str = "a-test-token";

/// A Korean line carrying foreign words and a count, which the conversion leaves words of.
const KOREAN_LINE: &str = "오늘 receiver와 agency에 PR 두 개를 올렸어요.";

/// A name table that does not answer is asked again in milliseconds, three tries to a line, so no test waits on the
/// policy's seconds.
const QUICK: Retries = Retries {
  first_wait: Duration::from_millis(40),
  longest_wait: Duration::from_millis(80),
  tries: 3,
};

/// The engine's routes on the scratch store with one served voice, its speech API out of reach so no line it takes in is
/// ever spoken, and its name table asked again [`QUICK`].
pub(crate) async fn engine(scratch: &Scratch) -> axum::Router {
  router(served(scratch, QUICK).await)
}

/// What [`engine`] serves, its name table asked again as `names` says: its context and its event log, for a test that
/// runs the service's own start steps.
async fn served(scratch: &Scratch, names: Retries) -> Served {
  let master = "[::1]:9";
  let settings_path = scratch.root.join("env").join("voice.toml");
  let settings = format!(
    r#"listen = "127.0.0.1:0"
address = "http://127.0.0.1:0"
token_file = "voice.token"
database = "{}"
data_root = "{}"

[units.node]
address = "http://[::1]:9"

[units.arbiter]
address = "http://{master}"

[units.web]
address = "http://[::1]:9"
"#,
    address_of(&scratch.name),
    scratch.root.display()
  );

  std::fs::write(&settings_path, settings).expect("the settings are written");

  let settings = Settings::read(&settings_path).expect("the settings read");
  let db = bmo_voice::store::connect(&settings.database, 4).await.expect("the store opens");

  bmo_voice::store::migrate(&db).await.expect("the store migrates");
  // The one voice, served, its speech API out of reach, so a line in it is never spoken.
  let folder = scratch.root.join("elsewhere").join("voice-a");

  std::fs::create_dir_all(&folder).expect("the voice folder is made");
  std::fs::write(
    folder.join("voice.toml"),
    "engine = \"openai-speech\"\n\n[speech]\naddress = \"http://[::1]:9\"\nmodel = \"model-a\"\nvoice = \"tester\"\n",
  )
  .expect("the voice is declared");
  db.execute_unprepared(&format!(
    r#"INSERT INTO "voices" ("name", "checkpoint", "reference", "cfg", "steps", "set_at")
       VALUES ('voice-a', '{}', '', 0, 0, 0)"#,
    folder.display()
  ))
  .await
  .expect("the voice is written");

  let units = Units::new(&settings).expect("the units are named");
  let context = Context {
    settings,
    db: db.clone(),
    units,
    waits: Default::default(),
    reads: Default::default(),
    transcription_reads: Default::default(),
    transcribing: Default::default(),
    clocks: Clocks {
      names,
      ..Clocks::default()
    },
    stops: Default::default(),
    cards: Default::default(),
    sounds: Default::default(),
    turns: Default::default(),
    speakers: Default::default(),
  };

  Served {
    context: Arc::new(context),
    events: Events::new(db),
    token: Some(Arc::new(TOKEN.to_owned())),
  }
}

pub(crate) async fn call(
  engine: &axum::Router,
  method: &str,
  path: &str,
  body: Option<Value>,
) -> (StatusCode, Value) {
  let request = Request::builder()
    .method(method)
    .uri(path)
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("accept", "application/json")
    .header("content-type", "application/json")
    .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
    .expect("a request");
  let answer = engine.clone().oneshot(request).await.expect("an answer");
  let status = answer.status();
  let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await.expect("a body");

  (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

// A synthesis read every 25 ms, at most 400 times, until it is as `done` says.
async fn read_until(engine: &axum::Router, id: i64, done: impl Fn(&Value) -> bool) -> Value {
  let mut read = Value::Null;

  for _ in 0..400 {
    (_, read) = call(engine, "GET", &format!("/syntheses/{id}"), None).await;

    if done(&read) {
      return read;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  panic!("synthesis {id} never came to it: {read}");
}

/// What a line's row keeps of its stages, read from the table itself: the converted line, what the conversion changed
/// and left, what the check found, and where the spoken words came from. None of it reaches a caller, so a test reads
/// it as the store keeps it (`docs/store.md`, `voice_syntheses`).
async fn kept(store: &mut PgConnection, id: i64) -> Record {
  let held = store
    .fetch_one(
      format!(
        r#"SELECT "converted", "changed", "left_words", "found", "spoken_from"
            FROM "voice_syntheses" WHERE "id" = {id}"#
      )
      .as_str(),
    )
    .await
    .expect("the line's record is kept");

  Record {
    converted: held.get("converted"),
    changed: held.get("changed"),
    left: held.get("left_words"),
    found: held.get("found"),
    from: held.get("spoken_from"),
  }
}

/// The record's columns, as the table keeps them: each null where its stage never ran, and JSON where it ran.
struct Record {
  converted: Option<String>,
  changed: Option<String>,
  left: Option<String>,
  found: Option<String>,
  from: Option<String>,
}

/// One word a conversion changed.
fn change(written: &str, said: &str, rule: Rule) -> Change {
  Change {
    written: written.to_owned(),
    said: said.to_owned(),
    rule,
  }
}

#[test]
fn the_check_finds_the_first_word_left_unconverted_and_only_finds_it() {
  assert_eq!(unconverted("오늘 백업이 끝났습니다.", Language::Ko), None);

  let found = unconverted("오늘 큐웬 Qwen3 모델이 섰습니다", Language::Ko).expect("a Latin word");

  assert_eq!(found.word, "Qwen3");
  assert_eq!(found.holds, "a Latin letter");
  assert_eq!(unconverted("이천이십육 년 3월", Language::Ko).expect("a digit").holds, "a digit");
  assert_eq!(unconverted("문서는 docs/layout 에", Language::Ko).expect("a path").word, "docs/layout");
  assert!(unconverted("강조된 **말**", Language::Ko).is_some(), "markup");
  assert!(unconverted("   ", Language::Ko).is_some(), "nothing to say");
  assert!(unconverted("a mark \u{E000} here", Language::En).is_some(), "a private mark");
  assert_eq!(unconverted("The backup finished.", Language::En), None);
  assert_eq!(
    unconverted("The 백업 finished.", Language::En).expect("Hangul").holds,
    "a Hangul letter"
  );
}

#[test]
fn a_lines_language_is_the_one_more_of_its_words_are_written_in() {
  assert_eq!(
    Language::of_line("BMO 왔어"),
    Some(Language::Ko),
    "as many Korean words as English is Korean"
  );
  assert_eq!(
    Language::of_line("`cargo check --all-targets`가 통과했어요"),
    Some(Language::Ko),
    "a word with a particle written onto it is a Korean word"
  );
  assert_eq!(
    Language::of_line("Say hello to 비모 for me, please."),
    Some(Language::En),
    "an English sentence carrying a Korean name stays English"
  );
  assert_eq!(
    Language::of_line("Ｈｅｌｌｏ ｔｈｅｒｅ"),
    Some(Language::En),
    "full-width Latin letters are Latin"
  );
  assert_eq!(Language::of_line("12:30 — 3.5%"), None, "figures alone say no language");
  assert_eq!(Language::of_line("   "), None);
}

#[tokio::test]
async fn a_briefing_naming_no_language_is_said_in_the_one_its_words_are_in() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");
  let lines = [
    ("Hi Haas! It's me, BMO! Now I am speaking English, just for you.", "en"),
    ("오늘 백업이 끝났습니다.", "ko"),
    (KOREAN_LINE, "ko"),
  ];

  for (written, language) in lines {
    let (status, made) = call(
      &engine,
      "POST",
      "/briefings",
      Some(
        json!({ "voiceName": "voice-a", "text": written, "chatId": 7, "kind": "speech", "plays": false }),
      ),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED, "{made}");

    let synthesis = made["synthesisId"].as_i64().expect("its synthesis");
    let held = store
      .fetch_one(format!(r#"SELECT "language" FROM "voice_syntheses" WHERE "id" = {synthesis}"#).as_str())
      .await
      .expect("the line's language is kept");
    let said: String = held.get("language");

    assert_eq!(said, language, "{written} is said in {language}");
  }

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn a_line_the_conversion_leaves_words_of_is_spoken_on_its_converted_words_and_keeps_what_it_left() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");
  let line = "오늘 Qwen 모델이 섰습니다.";

  let (status, made) =
    call(&engine, "POST", "/syntheses", Some(json!({ "voiceName": "voice-a", "text": line }))).await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!(
    made["spoken"], line,
    "the word the conversion could not say is spoken as it is written, with no model asked and no wait on one"
  );
  assert_eq!(made["wait"]["on"], "speech", "the words stage is over at once: {made}");

  let id = made["id"].as_i64().expect("an id");
  let kept = kept(&mut store, id).await;

  assert_eq!(kept.converted.as_deref(), Some(line));
  assert!(
    kept.left.as_deref().is_some_and(|held| held.contains("\"written\":\"Qwen\"")),
    "the word it left is named in the record: {:?}",
    kept.left
  );
  assert!(
    kept.found.as_deref().is_some_and(|found| found.contains("Qwen")),
    "what the check found in the spoken words is kept: {:?}",
    kept.found
  );
  assert_eq!(kept.from.as_deref(), Some("code"), "the words the voice is handed are the rules' own");

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn a_line_the_conversion_sets_is_spoken_from_it_and_keeps_what_it_changed() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let line = "오늘 아침 브리핑입니다. 시장은 어제보다 조금 안정을 되찾았고, 투자자들은 다음 주에 나올 물가 \
    지표와 금리 전망을 기다리고 있습니다. 11월 5일 발표된 지표 가운데 소비자 물가가 가장 눈에 띄었고, \
    시장의 반응도 잠잠했습니다.";
  let settled = line.replace("11월 5일", "십일월 오일");
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(
      r#"INSERT INTO "voice_names" ("written", "ko", "en", "set_at")
         VALUES ('11월', '십일월', '', 0), ('5일', '오일', '', 0)"#,
    )
    .await
    .expect("the settled readings are written");

  let (status, made) =
    call(&engine, "POST", "/syntheses", Some(json!({ "voiceName": "voice-a", "text": line }))).await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!(
    made["spoken"],
    settled.as_str(),
    "the answer already holds the words the conversion gave"
  );
  assert_eq!(made["text"], line, "the written line stands as given, nothing of it lost");

  let id = made["id"].as_i64().expect("an id");
  let kept = kept(&mut store, id).await;

  assert_eq!(kept.converted.as_deref(), Some(settled.as_str()));
  assert!(
    kept
      .changed
      .as_deref()
      .is_some_and(|held| held.contains("\"written\":\"11월\"") && held.contains("\"said\":\"십일월\"")),
    "each reading the table put in is kept: {:?}",
    kept.changed
  );
  assert_eq!(kept.left.as_deref(), Some("[]"), "the conversion left nothing, though it ran");
  assert_eq!(kept.found, None, "nothing was found");
  assert_eq!(kept.from.as_deref(), Some("code"));

  store.close().await.expect("the store connection closes");
}

#[test]
fn a_lines_converted_words_are_trimmed_and_found_wrong_but_spoken_and_bounded_by_the_most_a_line_holds() {
  let conversion = |line: &str| convert::Converted {
    line: line.to_owned(),
    changed: vec![],
    left: vec![],
  };
  let most = spoken::MOST_SPOKEN;

  let clean =
    spoken::mechanical(&conversion("  오늘 백업이 끝났습니다. \n"), Language::Ko).expect("spoken");

  assert_eq!(clean.words, "오늘 백업이 끝났습니다.");
  assert!(clean.found.is_none());

  let changed = convert::Converted {
    line: "백업이 끝났습니다.".to_owned(),
    changed: vec![change("Qwen", "퀜", Rule::Name)],
    left: vec![],
  };

  assert_eq!(spoken::mechanical(&changed, Language::Ko).expect("spoken").words, "백업이 끝났습니다.");

  let left = convert::Converted {
    line: "백업이 Qwen 끝났습니다.".to_owned(),
    changed: vec![],
    left: vec![Left {
      written: "Qwen".to_owned(),
      reason: Reason::NoRule,
    }],
  };
  let made = spoken::mechanical(&left, Language::Ko).expect("a line with a word left is spoken");

  assert_eq!(made.words, "백업이 Qwen 끝났습니다.", "the left word stands as written");
  assert!(made.found.is_some_and(|found| found.to_string().contains("Qwen")), "and is found");

  assert!(
    matches!(
      spoken::mechanical(&conversion(&"가".repeat(most + 1)), Language::Ko),
      Err(Unspeakable::TooLong)
    ),
    "words past the bound every line is spoken within are refused"
  );
  assert_eq!(
    spoken::mechanical(&conversion("The backup finished."), Language::En)
      .expect("spoken")
      .words,
    "The backup finished."
  );
}

#[tokio::test]
async fn a_name_table_that_does_not_answer_leaves_the_line_converting_until_it_answers() {
  let scratch = Scratch::new().await;
  let engine = router(
    served(
      &scratch,
      Retries {
        tries: 400,
        ..QUICK
      },
    )
    .await,
  );
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(r#"ALTER TABLE "voice_names" RENAME TO "voice_names_away""#)
    .await
    .expect("the table is away");

  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "오늘 백업이 끝났습니다.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!(made["spoken"], Value::Null, "{made}");
  assert_eq!(made["state"], "waiting", "{made}");

  let id = made["id"].as_i64().expect("an id");
  let waiting = read_until(&engine, id, |read| {
    read["waitingOn"].as_str().is_some_and(|on| on.contains("asked again in"))
  })
  .await;

  assert_eq!(waiting["wait"]["on"], "words", "{waiting}");

  store
    .execute(r#"ALTER TABLE "voice_names_away" RENAME TO "voice_names""#)
    .await
    .expect("the table is back");

  let spoken = read_until(&engine, id, |read| read["spoken"].is_string()).await;

  assert_eq!(spoken["spoken"], "오늘 백업이 끝났습니다.", "{spoken}");

  let kept = kept(&mut store, id).await;

  assert_eq!(kept.from.as_deref(), Some("code"));
  assert_eq!(kept.left.as_deref(), Some("[]"));

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn a_line_whose_name_table_never_answers_fails_after_its_tries_saying_why() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(r#"ALTER TABLE "voice_names" RENAME TO "voice_names_away""#)
    .await
    .expect("the table is away");

  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "오늘 백업이 끝났습니다.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let failed = read_until(&engine, id, |read| read["state"] == "failed").await;

  assert!(
    failed["failure"]
      .as_str()
      .unwrap_or_default()
      .contains("could not be converted after 3 tries"),
    "{failed}"
  );

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn spoken_words_a_caller_gives_are_checked_and_refused_naming_the_word_never_mended() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let (status, refused) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen is up.", "spoken": "Qwen 이 섰습니다.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
  assert_eq!(refused["code"], "unconverted-run");
  assert!(refused["error"].as_str().unwrap_or_default().contains("\"Qwen\""), "{refused}");

  let (status, refused) = call(
    &engine,
    "POST",
    "/briefings",
    Some(
      json!({ "voiceName": "voice-a", "text": "Up at 3.", "spoken": "3시에 섰습니다.", "language": "ko", "chatId": 1,
      "kind": "summary" }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
  assert_eq!(refused["code"], "unconverted-run");

  let (status, refused) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(
      json!({ "voiceName": "voice-a", "text": "CPU 12%", "spoken": "시피유 시비퍼센트", "language": "ko" }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "a number not said as written: {refused}");
  assert!(refused["error"].as_str().unwrap_or_default().contains("\"12%\""), "{refused}");

  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen is up.", "spoken": "퀜이 섰습니다.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!(made["text"], "Qwen is up.", "the written words are kept as given");
  assert_eq!(made["spoken"], "퀜이 섰습니다.");

  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(
      json!({ "voiceName": "voice-a", "text": "Qwen is up.", "spoken": "Kwen is up.", "language": "en" }),
    ),
  )
  .await;

  assert_eq!(
    status,
    StatusCode::CREATED,
    "an English line in a Korean voice is checked in English: {made}"
  );

  // A word the table settles is said as the row settles it, and a caller's own words speak no line over it: the
  // conversion has written the row's reading into the line before the caller's words are held to the check.
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(
      r#"INSERT INTO "voice_names" ("written", "ko", "en", "set_at") VALUES ('Nuxt', '넉스트', '', 0)"#,
    )
    .await
    .expect("the owner's row is written");
  store.close().await.expect("the store connection closes");

  let (status, refused) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(
      json!({ "voiceName": "voice-a", "text": "Nuxt 모델이 섰습니다.", "spoken": "너크스트 모델이 섰습니다.",
        "language": "ko" }),
    ),
  )
  .await;

  assert_eq!(
    status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "a caller speaks no name over the row: {refused}"
  );
  assert!(
    refused["error"].as_str().unwrap_or_default().contains("\"넉스트\""),
    "the sentence names the reading the engine's own conversion wrote: {refused}"
  );

  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(
      json!({ "voiceName": "voice-a", "text": "Nuxt 모델이 섰습니다.", "spoken": "넉스트 모델이 섰습니다.",
        "language": "ko" }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "the row's own reading stands: {made}");

  let (status, _) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Up.", "spoken": "Up.", "language": "fr" })),
  )
  .await;

  assert_eq!(status, StatusCode::BAD_REQUEST);
}

// A line a stopped process left goes on: its words are converted again as it is taken up, and its card waits however
// long it takes, so the runtime is let go without waiting for what was taken up.
#[test]
fn the_lines_a_stopped_process_left_are_taken_up_as_the_next_starts() {
  let runtime = tokio::runtime::Runtime::new().expect("a runtime");

  runtime.block_on(takes_up_left_lines());
  runtime.shutdown_background();
}

async fn takes_up_left_lines() {
  let scratch = Scratch::new().await;
  let served = served(&scratch, QUICK).await;
  let engine = router(Served {
    context: Arc::clone(&served.context),
    events: served.events.clone(),
    token: served.token.clone(),
  });
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(
      r#"INSERT INTO "voice_syntheses" ("id", "voice_name", "text", "spoken", "language", "state", "created_at")
         VALUES (900, 'voice-a', 'Qwen is up.', '퀜이 섰습니다.', 'ko', 'speaking', 0),
                (901, 'voice-gone', 'Gone.', NULL, NULL, 'waiting', 0),
                (902, 'voice-a', '오늘 Qwen 이 섰습니다.', NULL, 'ko', 'waiting', 0),
                (903, 'voice-a', '오늘 백업이 끝났습니다.', NULL, 'ko', 'waiting', 0)"#,
    )
    .await
    .expect("the lines a process left are written");

  let taken = bmo_voice::http::take_up(Arc::clone(&served.context), served.events.clone())
    .await
    .expect("the left lines are read");

  assert_eq!(taken, 3, "the lines whose voice stands are taken up");

  let spoken = read_until(&engine, 900, |read| read["state"] == "failed").await;

  assert_eq!(spoken["spoken"], "퀜이 섰습니다.", "it is spoken from its own spoken words: {spoken}");

  let (_, gone) = call(&engine, "GET", "/syntheses/901", None).await;

  assert_eq!(gone["state"], "failed", "a line whose voice is gone fails: {gone}");

  // A line an earlier process left carries no conversion of this one's: it is converted again as it is taken up and
  // spoken on its converted words, a word the rules left among them.
  let left = read_until(&engine, 902, |read| read["spoken"].is_string()).await;

  assert_eq!(left["spoken"], "오늘 Qwen 이 섰습니다.", "{left}");

  let kept_left = kept(&mut store, 902).await;

  assert!(
    kept_left.left.as_deref().is_some_and(|held| held.contains("\"written\":\"Qwen\"")),
    "the word it left is kept: {:?}",
    kept_left.left
  );

  let settled = read_until(&engine, 903, |read| read["spoken"].is_string()).await;

  assert_eq!(settled["spoken"], "오늘 백업이 끝났습니다.", "{settled}");

  let kept = kept(&mut store, 903).await;

  assert_eq!(kept.converted.as_deref(), Some("오늘 백업이 끝났습니다."));
  assert_eq!(kept.from.as_deref(), Some("code"), "the record says which stage said the words");

  store.close().await.expect("the store connection closes");
}

#[test]
fn a_template_is_filled_with_the_values_of_its_marks() {
  assert_eq!(
    fill("{hours} to {minutes}", &[("hours", "one"), ("minutes", "two")]).expect("the template fills"),
    "one to two"
  );
}

#[test]
fn a_template_with_a_mark_no_value_is_given_for_fails_naming_it() {
  let failed = fill("{missing} left", &[("hours", "one")]).expect_err("the mark has no value");

  assert_eq!(failed.template, "{missing} left");
  assert!(
    failed
      .to_string()
      .starts_with("the template \"{missing} left\" of data/ko/voice-script.yaml does not fill"),
    "{failed}"
  );
}

/// The language's words as its data file holds them, with the template of a date unable to fill.
fn words_with_an_unfillable_date() -> VoiceScript {
  let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/ko/voice-script.yaml");
  let mut script: VoiceScript =
    serde_saphyr::from_str(&std::fs::read_to_string(file).expect("the data file reads"))
      .expect("it parses");

  script.figures.date = "{missing}-{month}-{day}".to_owned();
  script
}

#[test]
fn a_figure_whose_template_does_not_fill_is_an_error_and_not_a_word_that_is_no_figure() {
  let script = words_with_an_unfillable_date();
  let failed =
    read_run_in(&script.figures, "2026-12-03", "").expect_err("the date's template does not fill");

  assert_eq!(failed.template, "{missing}-{month}-{day}");
  assert!(failed.to_string().contains("data/ko/voice-script.yaml"), "{failed}");

  assert_eq!(read_run_in(&script.figures, "2026-12-03", " "), Err(failed), "whatever follows the run");

  let clock = read_run_in(&script.figures, "03:47", "");

  assert!(matches!(clock, Ok(Some(_))), "a figure whose template fills is read: {clock:?}");
  assert_eq!(clock, read_run_in(&VOICE_SCRIPT.figures, "03:47", ""));
  assert_eq!(read_run_in(&script.figures, "abc", ""), Ok(None), "a run that is no figure");
}
