//! The spoken words (`docs/boundary-api.md`, 「The spoken words」, 「How the engine derives the spoken words」): every
//! line is converted by code before anything else is done with it, and a line the conversion settles is spoken with its
//! converted words and asks no model at all, its row keeping that as where its words came from; a line an earlier
//! process left is converted again as it is taken up. A line the conversion leaves a word for goes to a model on a slot
//! of agency's pool asked for the asker the line names, a briefing's, a synthesis's and a line's taken up after a
//! restart alike, handed its converted line and never the name table, held to the check against that one line every
//! try, an answer that fails asked again naming the word and the refusal kept with the row, and the readings the model
//! chose kept without writing over a row that stands; a caller's own `spoken` is held to the same check, so a word the
//! table settles cannot be spoken over, and is refused naming the first word that fails, never mended; with no agency
//! named a line left for the review waits, saying so, and a settled line needs no agency at all; a slot the pool holds
//! back says what it is held for while the line waits, and one never let in ends the line naming that, its one
//! slot to a try and each of them given back; every try goes out under a name of its own, and a line whose tries
//! are spent fails saying why, its briefing carrying that why as its own; but a road that refuses one cause on try
//! after try ends the line on its repeats, where a slot the pool holds and an answer the check refuses are still
//! asked every try; the request writes every sentence of its own in English whatever the line is in; and a line
//! stopped while its words are derived gives back what it holds of agency.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode, Uri};
use axum::routing::{delete, get, post};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::events::Events;
use bmo_voice::http::{Served, router};
use bmo_voice::script::convert::{self, Change, Left, Reason, Rule};
use bmo_voice::script::figures::testing::read_run_in;
use bmo_voice::script::reading::Language;
use bmo_voice::script::unconverted::{found, unconverted};
use bmo_voice::script::words::{VOICE_SCRIPT, VoiceScript, fill};
use bmo_voice::settings::Settings;
use bmo_voice::speech::spoken::{self, Pacing, testing};
use bmo_voice::store::syntheses::Correction;
use bmo_voice::units::Units;
use serde_json::{Value, json};
use sqlx::postgres::PgConnection;
use sqlx::{Connection, Executor, Row};
use tower::ServiceExt;

use super::scratch::{Scratch, address_of};

const TOKEN: &str = "a-test-token";

/// A Korean line carrying foreign words and a count, so its prompt holds material in both languages.
const KOREAN_LINE: &str = "오늘 receiver와 agency에 PR 두 개를 올렸어요.";

/// What the conversion makes of a line with no names in the voice name table.
fn converted_with_no_names(line: &str, language: Language) -> convert::Converted {
  convert::convert(line, language, &[]).expect("the figure templates fill")
}

/// The words a conversion settles, none where it leaves a model to be asked.
fn settled_words(conversion: &convert::Converted, language: Language) -> Option<&str> {
  spoken::settled(conversion, language).expect("the figure templates fill")
}

/// One correction a review answered.
fn correction(written: &str, said: &str) -> Correction {
  Correction {
    written: written.to_owned(),
    said: said.to_owned(),
  }
}

/// One word a conversion changed.
fn change(written: &str, said: &str, rule: Rule) -> Change {
  Change {
    written: written.to_owned(),
    said: said.to_owned(),
    rule,
  }
}

/// A derivation's tries paced in milliseconds, three to a line and the pool asked again every two, so no test waits
/// on the policy's seconds. Its count of the same cause stands past its tries, so none of these lines is given up on
/// before its tries are spent; [`GIVEN_UP`] paces that rule.
const QUICK: Pacing = Pacing {
  first_wait: Duration::from_millis(40),
  longest_wait: Duration::from_millis(80),
  tries: 3,
  same_cause_tries: 4,
  ask_again: Duration::from_millis(2),
};

/// A derivation whose give-up stands inside its tries: a road that refuses the same cause twice running ends the
/// line, while a line only being waited on still asks every one of its five tries.
const GIVEN_UP: Pacing = Pacing {
  first_wait: Duration::from_millis(40),
  longest_wait: Duration::from_millis(80),
  tries: 5,
  same_cause_tries: 2,
  ask_again: Duration::from_millis(2),
};

/// The policy's own pacing, whose first wait outlasts what a test reads.
fn policy_pacing() -> Pacing {
  Clocks::default().spoken
}

/// The engine's routes on the scratch store with one served voice, its speech API out of reach so no line it takes in is
/// ever spoken, its agency the one `agency` names, or none, and its derivations paced [`QUICK`].
async fn engine(scratch: &Scratch, agency: Option<std::net::SocketAddr>) -> axum::Router {
  router(served(scratch, agency, QUICK).await)
}

/// What [`engine`] serves, its derivations paced as `pacing` says: its context and its event log, for a test that runs
/// the service's own start steps.
async fn served(scratch: &Scratch, agency: Option<std::net::SocketAddr>, pacing: Pacing) -> Served {
  let master = "[::1]:9";
  let agency =
    agency.map_or_else(String::new, |at| format!("\n[units.agency]\naddress = \"http://{at}\"\n"));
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
{agency}"#,
    address_of(&scratch.name),
    scratch.root.display()
  );

  std::fs::write(&settings_path, settings).expect("the settings are written");

  let settings = Settings::read(&settings_path).expect("the settings read");
  let db = bmo_voice::store::connect(&settings.database, 4).await.expect("the store opens");

  bmo_voice::store::migrate(&db).await.expect("the store migrates");
  // The one voice, served, its folder outside the voices root, so a line in it is never spoken.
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
    clocks: Clocks {
      spoken: pacing,
      ..Clocks::default()
    },
    stops: Default::default(),
  };

  Served {
    context: Arc::new(context),
    events: Events::new(db),
    token: Some(Arc::new(TOKEN.to_owned())),
  }
}

use sea_orm::ConnectionTrait;

async fn call(engine: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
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

async fn read_until(engine: &axum::Router, id: i64, done: impl Fn(&Value) -> bool) -> Value {
  read_within(engine, id, 400, done).await
}

/// What a line's row keeps of its stages, read from the table itself: the converted line, what the conversion changed
/// and left, what the review corrected, what the check refused, and where the spoken words came from. None of it
/// reaches a caller, so a test reads it as the store keeps it (`docs/store.md`, `voice_syntheses`).
async fn kept(store: &mut PgConnection, id: i64) -> Record {
  let held = store
    .fetch_one(
      format!(
        r#"SELECT "converted", "changed", "left_words", "corrected", "found", "spoken_from"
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
    corrected: held.get("corrected"),
    found: held.get("found"),
    from: held.get("spoken_from"),
  }
}

/// The record's columns, as the table keeps them: each null where its stage never ran, and JSON where it ran.
struct Record {
  converted: Option<String>,
  changed: Option<String>,
  left: Option<String>,
  corrected: Option<String>,
  found: Option<String>,
  from: Option<String>,
}

// A synthesis read every 25 ms, at most `looks` times, until it is as `done` says.
async fn read_within(engine: &axum::Router, id: i64, looks: u32, done: impl Fn(&Value) -> bool) -> Value {
  let mut read = Value::Null;

  for _ in 0..looks {
    (_, read) = call(engine, "GET", &format!("/syntheses/{id}"), None).await;

    if done(&read) {
      return read;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  panic!("synthesis {id} never came to it: {read}");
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
  let asked = Arc::new(Asked::default());
  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");
  let lines = [
    ("Hi Haas! It's me, BMO! Now I am speaking English, just for you.", "en"),
    ("오늘 백업이 끝났습니다.", "ko"),
    (KOREAN_LINE, "ko"),
  ];

  for (written, language) in lines {
    *asked.answers.lock().unwrap() = vec![
      r#"{"corrections": [{"written": "receiver와", "said": "리시버와"}, {"written": "agency에", "said": "에이전시에"},
        {"written": "PR", "said": "피알"}]}"#
        .to_owned(),
    ];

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

#[test]
fn an_answer_is_read_out_of_the_text_round_it_and_held_to_the_check() {
  let conversion = converted_with_no_names("백업이 끝났습니다.", Language::Ko);
  let fenced = "```json\n{\"corrections\": []}\n```";

  assert_eq!(
    testing::mends(fenced, &conversion, Language::Ko).as_deref(),
    Ok("백업이 끝났습니다."),
    "a review that mends nothing leaves the converted line standing"
  );
  assert!(testing::mends("no object here", &conversion, Language::Ko).is_err());

  // Spoken words past the most a line holds do not stand, and are asked again; at the bound they stand.
  let most = bmo_voice::speech::spoken::MOST_SPOKEN;
  let at_most = converted_with_no_names(&"가".repeat(most), Language::Ko);
  let past = converted_with_no_names(&"가".repeat(most + 1), Language::Ko);

  assert_eq!(
    testing::mends(r#"{"corrections": []}"#, &at_most, Language::Ko).map(|words| words.chars().count()),
    Ok(most)
  );
  assert!(
    testing::mends(r#"{"corrections": []}"#, &past, Language::Ko)
      .expect_err("too long")
      .contains("30000 characters")
  );

  // A word the review answers has to be a word of the line, and its reading has to say what the word was written as.
  let unread = converted_with_no_names("12% 사용 중입니다.", Language::Ko);
  let refused = testing::mends(
    r#"{"corrections": [{"written": "십이퍼센트", "said": "시비퍼센트"}]}"#,
    &unread,
    Language::Ko,
  )
  .expect_err("12 misread");

  assert!(refused.contains("12"), "the answer is asked again naming the number: {refused}");
  assert!(unread.line.contains("십이퍼센트"), "{}", unread.line);

  // The send hands the script, the converted line and the two lists, and no reading of the name table.
  let mixed = converted_with_no_names("12%를 남겼어요. Qwen이 봤어요", Language::Ko);
  let prompt = testing::prompt(Language::Ko, "12%를 남겼어요. Qwen이 봤어요", &mixed, None);

  assert!(prompt.contains("The line's language: Korean"), "{prompt}");
  assert!(
    prompt.contains("- 12%를: 십이퍼센트를"),
    "the changed list says what the rules put in: {prompt}"
  );
  assert!(
    prompt.contains("- Qwen이: no row of the table"),
    "the left list says what nothing could say, and why: {prompt}"
  );
  assert!(
    !prompt.contains("The agreed readings") && !prompt.contains("- Nuxt:"),
    "no reading of the table is handed over: {prompt}"
  );
  assert!(
    prompt.contains("십이퍼센트를 남겼어요. Qwen이 봤어요"),
    "the converted line reaches the review beside the script: {prompt}"
  );
  assert!(
    prompt.contains("- 오점오: 오쩌모"),
    "a Korean send shows runs written as they sound: {prompt}"
  );

  let english_line = converted_with_no_names("The backup finished at 12%.", Language::En);
  let english = testing::prompt(Language::En, "The backup finished at 12%.", &english_line, None);

  assert!(
    !english.contains("the way it sounds"),
    "the Korean examples stay out of an English send: {english}"
  );
}

#[test]
fn the_request_of_a_korean_line_writes_every_sentence_of_its_own_in_english() {
  // An answer that left the line as written is asked again naming its word, and that word is material too.
  let failed = found(KOREAN_LINE, KOREAN_LINE, Language::Ko).expect("the figure templates fill");

  assert!(
    failed.is_some(),
    "an answer holding the written words as they stand does not stand: {failed:?}"
  );

  let conversion = converted_with_no_names(KOREAN_LINE, Language::Ko);
  let prompt = testing::prompt(Language::Ko, KOREAN_LINE, &conversion, failed.as_ref());

  // What the line carries is handed as material, never as an instruction: its own words, what the rules changed and
  // left, the examples of runs written as they sound, and the word a last answer failed on.
  let mut material: Vec<String> = KOREAN_LINE.split_whitespace().map(str::to_owned).collect();
  material.push(KOREAN_LINE.to_owned());
  material.extend(VOICE_SCRIPT.spoken.sounded.iter().flatten().cloned());

  let its_own = prompt
    .lines()
    .filter(|row| !row.trim().is_empty())
    .filter(|row| !material.iter().any(|piece| !piece.is_empty() && row.contains(piece.as_str())))
    .filter(|row| !row.is_ascii())
    .collect::<Vec<_>>();

  assert!(
    its_own.is_empty(),
    "every sentence the request writes itself is English: {its_own:?}\n{prompt}"
  );

  // An English line's request is English throughout, its examples of Korean runs standing out of it.
  let spoken = "The backup finished at twelve percent.";
  let english_line = converted_with_no_names(spoken, Language::En);
  let english = testing::prompt(Language::En, spoken, &english_line, None);

  assert!(english.is_ascii(), "an English send hands nothing in another language: {english}");
}

#[tokio::test]
async fn spoken_words_a_caller_gives_are_checked_and_refused_naming_the_word_never_mended() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch, None).await;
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

// The derivation of a line with no agency named waits the policy's seconds before its next try, so the runtime is let
// go without waiting for it.
#[test]
fn written_words_alone_wait_saying_so_while_no_agency_is_named() {
  let runtime = tokio::runtime::Runtime::new().expect("a runtime");

  runtime.block_on(waits_with_no_agency());
  runtime.shutdown_background();
}

async fn waits_with_no_agency() {
  let scratch = Scratch::new().await;
  let engine = router(served(&scratch, None, policy_pacing()).await);
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen is up.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!(made["spoken"], Value::Null);

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| {
    read["waitingOn"].as_str().is_some_and(|on| on.contains("no agency is named"))
  })
  .await;

  assert_eq!(read["state"], "waiting", "{read}");
  assert_eq!(read["spoken"], Value::Null);
}

/// What the stand-in agency was asked, and the answers its sends give in order.
#[derive(Default)]
struct Asked {
  slots: Mutex<Vec<Value>>,
  admissions: AtomicU32,
  bound: Mutex<Vec<Value>>,
  starts: Mutex<Vec<Value>>,
  prompts: Mutex<Vec<String>>,
  names: Mutex<Vec<String>>,
  given_back: Mutex<Vec<Value>>,
  owners_released: Mutex<Vec<String>>,
  ended: Mutex<Vec<String>>,
  answers: Mutex<Vec<String>>,
  /// Where the pool is to hold every slot back, the sentence it says why; the slot is never let in while it stands.
  hold: Mutex<Option<String>>,
}

// What marks a stand-in send's answer as a send that failed with no answer, its reason after it.
const ENDED: &str = "ended:";

// A refusal as agency answers one.
fn refused(status: StatusCode, code: &str, error: String) -> (StatusCode, axum::Json<Value>) {
  (status, axum::Json(json!({ "code": code, "error": error })))
}

// The slot the stand-in lets in: the role's order's road.
fn slot_of(state: &str) -> Value {
  json!({ "token": "slot-1", "state": state, "role": "transliterator", "path": null, "provider": "deepseek",
    "model": "deepseek-flash", "effort": "low", "heldFor": null })
}

async fn stand_in_agency(asked: Arc<Asked>) -> std::net::SocketAddr {
  let router = axum::Router::new()
    .route(
      "/slot-requests",
      post(|State(asked): State<Arc<Asked>>, axum::Json(ask): axum::Json<Value>| async move {
        // A slot's ask as agency reads it: a request key, an owner and a role, and a road named whole or not at all.
        if ["requestKey", "owner", "role"].iter().any(|part| !ask[*part].is_string()) {
          return refused(StatusCode::BAD_REQUEST, "bad-request", format!("an ask lacks a part: {ask}"));
        }

        if ask.get("provider").is_some() != ask.get("model").is_some() {
          let why = "A slot's road names its provider and its model together".to_owned();

          return refused(StatusCode::BAD_REQUEST, "bad-request", why);
        }

        asked.slots.lock().unwrap().push(ask);
        (StatusCode::CREATED, axum::Json(slot_of("waiting")))
      })
      // An owner's release: everything the owner holds given back.
      .delete(
        |State(asked): State<Arc<Asked>>,
         axum::extract::Query(query): axum::extract::Query<std::collections::BTreeMap<String, String>>| async move {
          let owner = query.get("owner").cloned().unwrap_or_default();
          let held = asked.slots.lock().unwrap().iter().filter(|ask| ask["owner"] == owner.as_str()).count();

          asked.owners_released.lock().unwrap().push(owner);
          axum::Json(json!({ "cancelled": held, "released": 0, "reservations": 0, "sessionsEnded": [] }))
        },
      ),
    )
    .route(
      "/slot-requests/{token}",
      // The request as the pool holds it: its state and what it is held back for, which no admission answers.
      get(|State(asked): State<Arc<Asked>>| async move {
        let held = asked.hold.lock().unwrap().clone();
        let state = if held.is_some() { "waiting" } else { "active" };

        axum::Json(
          json!({ "token": "slot-1", "role": "transliterator", "state": state, "heldFor": held,
            "endedBy": null, "outcome": null }),
        )
      })
      .patch(|State(asked): State<Arc<Asked>>, axum::Json(change): axum::Json<Value>| async move {
        match change["state"].as_str() {
          Some("finished") => {
            asked.given_back.lock().unwrap().push(change);
            axum::Json(json!({ "held": true, "stoodDown": false, "note": null }))
          }
          Some(_) => {
            asked.bound.lock().unwrap().push(change);
            axum::Json(slot_of("active"))
          }
          // Its admission: it is let in on the owner's second ask, unless the pool is held to answer nothing.
          None => {
            if asked.hold.lock().unwrap().is_some() {
              return axum::Json(
                json!({ "request": Value::Null, "state": "waiting", "endedBy": null, "outcome": null, "demand": null }),
              );
            }

            let (request, state) = match asked.admissions.fetch_add(1, Ordering::SeqCst) {
              0 => (Value::Null, "waiting"),
              _ => (slot_of("active"), "active"),
            };

            axum::Json(
              json!({ "request": request, "state": state, "endedBy": null, "outcome": null, "demand": null }),
            )
          }
        }
      }),
    )
    .route(
      "/sessions",
      post(|State(asked): State<Arc<Asked>>, axum::Json(start): axum::Json<Value>| async move {
        // A role's start as agency reads it: on an active slot, naming no road of its own that is not the slot's.
        if start["scope"] != "role" {
          return refused(StatusCode::BAD_REQUEST, "bad-request", format!("not a role's start: {start}"));
        }

        if start["slot"] != "slot-1" || asked.admissions.load(Ordering::SeqCst) < 2 {
          let why = format!("No active slot request holds the token {}", start["slot"]);

          return refused(StatusCode::UNPROCESSABLE_ENTITY, "slot-not-active", why);
        }

        let slot = slot_of("active");

        if let Some(field) = ["role", "provider", "model"]
          .into_iter()
          .find(|field| start.get(*field).is_some_and(|named| *named != slot[*field]))
        {
          let why = format!("The slot's {field} is not {}", start[field]);

          return refused(StatusCode::UNPROCESSABLE_ENTITY, "contradicts-slot", why);
        }

        asked.starts.lock().unwrap().push(start);
        (StatusCode::CREATED, axum::Json(json!({ "id": "transliterator@run:1" })))
      }),
    )
    .route(
      "/sessions/{session}/messages",
      post(
        |State(asked): State<Arc<Asked>>, uri: Uri, axum::Json(send): axum::Json<Value>| async move {
          // The session's id as agency reads it: its segment unescaped, so an escaped `@` or `:` names no session.
          if uri.path() != "/sessions/transliterator@run:1/messages" {
            return refused(
              StatusCode::NOT_FOUND,
              "unknown-session",
              format!("no session at {}", uri.path()),
            );
          }

          // A role's session's send names no road: its provider, model and effort are the session's.
          if let Some(part) = ["provider", "model", "mapping", "workKey"]
            .iter()
            .find(|part| send.get(**part).is_some())
          {
            return refused(StatusCode::BAD_REQUEST, "bad-request", format!("a send names no `{part}`"));
          }

          if !send["prompt"].is_string() {
            return refused(StatusCode::BAD_REQUEST, "bad-request", "missing field `prompt`".to_owned());
          }

          asked
            .prompts
            .lock()
            .unwrap()
            .push(send["prompt"].as_str().unwrap_or_default().to_owned());
          asked.names.lock().unwrap().push(send["name"].as_str().unwrap_or_default().to_owned());
          let answer = asked.answers.lock().unwrap().remove(0);

          // An answer the test marks as an end is a send that wrote nothing: agency answers its outcome and reason.
          match answer.strip_prefix(ENDED) {
            Some(reason) => (
              StatusCode::CREATED,
              axum::Json(json!({ "outcome": "failed", "answer": null, "reason": reason })),
            ),
            None => (
              StatusCode::CREATED,
              axum::Json(json!({ "outcome": "answered", "answer": answer })),
            ),
          }
        },
      ),
    )
    .route(
      "/sessions/{session}",
      delete(|State(asked): State<Arc<Asked>>, Path(session): Path<String>| async move {
        asked.ended.lock().unwrap().push(session);
        StatusCode::NO_CONTENT
      }),
    )
    .with_state(asked);
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

#[tokio::test]
async fn written_words_alone_are_reviewed_on_a_slot_from_their_converted_line_and_a_failed_answer_asked_again()
 {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() = vec![
    // The first answer mends three of the four words the rules left and passes the name over, so the line it gives
    // still holds a word no Korean voice says.
    r#"{"corrections": [{"written": "and", "said": "그리고"}, {"written": "the", "said": "그"},
      {"written": "model", "said": "모델"}]}"#
      .to_owned(),
    // The second reads the name too, and reads the table's own word otherwise for this line alone.
    r#"{"corrections": [{"written": "and", "said": "그리고"}, {"written": "the", "said": "그"},
      {"written": "Qwen", "said": "퀜"}, {"written": "model", "said": "모델"},
      {"written": "넉스트", "said": "눅스트"}]}"#
      .to_owned(),
  ];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(
      r#"INSERT INTO "voice_names" ("written", "ko", "en", "set_at") VALUES
         ('Nuxt', '넉스트', '', 0), ('11월', '시비뤌', '', 0), ('Claude', '클로드', '', 0)"#,
    )
    .await
    .expect("an agreed reading is written");

  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Nuxt and the Qwen model", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["spoken"].is_string()).await;

  assert_eq!(read["spoken"], "눅스트 그리고 그 퀜 모델", "{read}");
  assert_eq!(read["text"], "Nuxt and the Qwen model", "the written words stand as given");

  let prompts = asked.prompts.lock().unwrap().clone();

  assert_eq!(prompts.len(), 2, "the failed answer is asked again: {prompts:?}");

  // The line reaches the review as the conversion gave it, with its two lists, and the name table stands out of the
  // send altogether: what the rules settled is already in the words it is handed, and a row the check refuses went
  // into none of them.
  assert!(
    prompts[0].contains("넉스트 and the Qwen model"),
    "the converted line is what the review works on: {}",
    prompts[0]
  );
  assert!(
    prompts[0].contains("Nuxt and the Qwen model"),
    "the script stands beside it: {}",
    prompts[0]
  );
  assert!(
    prompts[0].contains("- Nuxt: 넉스트") && prompts[0].contains("- Qwen: no row of the table"),
    "both lists are handed, the left word with the reason it was left: {}",
    prompts[0]
  );
  assert!(
    prompts[0].contains("The converted line, what the voice is handed")
      && !prompts[0].contains("The agreed readings"),
    "no reading of the table is handed over: {}",
    prompts[0]
  );
  assert!(
    !prompts[0].contains("Claude"),
    "a name the line holds no spelling of stands out of it: {}",
    prompts[0]
  );
  assert!(
    !prompts[0].contains("시비뤌"),
    "a row whose own reading the check refuses is put into no line: {}",
    prompts[0]
  );
  assert!(prompts[1].contains("\"Qwen\"") && prompts[1].contains("Latin letter"), "{}", prompts[1]);
  assert!(
    prompts[1].contains("넉스트 and the Qwen model"),
    "every try of the line hands and is held to the one converted line: {}",
    prompts[1]
  );

  let slot = asked.slots.lock().unwrap()[0].clone();

  assert_eq!(slot["role"], "transliterator");
  assert_eq!(slot["source"], "voice");
  assert_eq!(slot["owner"], format!("voice:synthesis:{id}"), "a slot's owner is its synthesis");
  assert!(
    slot["requestKey"]
      .as_str()
      .and_then(|key| key.strip_prefix(&format!("voice:synthesis:{id}:")))
      .is_some_and(|drawn| drawn.len() == 16 && drawn.chars().all(|c| c.is_ascii_hexdigit())),
    "its request key is its owner and a number drawn for the ask: {slot}"
  );
  assert!(
    slot.get("provider").is_none() && slot.get("model").is_none(),
    "the role's order picks the road: {slot}"
  );
  assert!(slot.get("askedBy").is_none(), "a line naming no asker asks its slot for none: {slot}");
  assert!(
    asked.admissions.load(Ordering::SeqCst) >= 2,
    "a waiting slot's admission is asked again"
  );
  assert!(
    asked.bound.lock().unwrap().is_empty(),
    "the engine binds no slot: agency binds it at the start"
  );

  let start = asked.starts.lock().unwrap()[0].clone();

  assert_eq!(start["scope"], "role");
  assert_eq!(start["slot"], "slot-1");
  assert_eq!(start["line"], "search");
  assert_eq!(start["toolsAllowed"], json!([]));
  assert!(
    start["systemPrompt"]
      .as_str()
      .is_some_and(|prompt| prompt.contains("corrections") && prompt.contains("the converted line")),
    "the review's instructions are the engine's own: {}",
    start["systemPrompt"]
  );
  assert_eq!(asked.slots.lock().unwrap().len(), 1, "one slot stands for the whole derivation");
  assert_eq!(asked.starts.lock().unwrap().len(), 1, "and one session: every try is a send in it");
  assert_eq!(asked.given_back.lock().unwrap().len(), 1, "the slot is given back once the words stand");
  assert_eq!(*asked.ended.lock().unwrap(), ["transliterator@run:1"], "and the session ended");

  let reading = |written: &str| format!(r#"SELECT "ko" FROM "voice_names" WHERE "written" = '{written}'"#);
  let qwen: String = store
    .fetch_one(reading("Qwen").as_str())
    .await
    .expect("the reading the review answered is kept")
    .get("ko");
  let nuxt: String = store.fetch_one(reading("Nuxt").as_str()).await.expect("the row stands").get("ko");

  assert_eq!(qwen, "퀜", "a name nothing held is read into the table for the next line");
  assert_eq!(nuxt, "넉스트", "a settled reading mended for the line writes no row");

  for (spelling, read) in [("and", "그리고"), ("the", "그"), ("model", "모델")] {
    let kept: String = store
      .fetch_one(reading(spelling).as_str())
      .await
      .unwrap_or_else(|why| panic!("the reading of {spelling} was not kept: {why}"))
      .get("ko");

    assert_eq!(kept, read, "a word nothing said how to read is read by what the review answered");
  }

  // What each stage gave stands with the row: the line as the conversion gave it, the reading it put in and the words
  // it left, what the review answered, and that its answer is what the voice is handed.
  let kept = kept(&mut store, id).await;

  assert_eq!(
    kept.converted.as_deref(),
    Some("넉스트 and the Qwen model"),
    "the converted line: {:?}",
    kept.converted
  );
  assert!(
    kept
      .corrected
      .as_deref()
      .is_some_and(|held| held.contains("\"said\":\"눅스트\"") && held.contains("\"said\":\"퀜\"")),
    "every word the review answered stands with the row, its own reading among them: {:?}",
    kept.corrected
  );
  assert!(
    kept.changed.as_deref().is_some_and(|held| held.contains("\"rule\":\"name\"")),
    "the table's reading is kept as the name rule's: {:?}",
    kept.changed
  );
  assert!(
    kept
      .left
      .as_deref()
      .is_some_and(|held| held.contains("\"written\":\"Qwen\"") && held.contains("\"reason\":\"no_rule\"")),
    "the word no rule settled is kept with its reason: {:?}",
    kept.left
  );
  assert_eq!(kept.found, None, "the line that came to be spoken passed the check");
  assert_eq!(kept.from.as_deref(), Some("review"), "the words the voice says came from the review");

  store.close().await.expect("the store connection closes");
}

// A line's asker reaches agency on every road a line comes in by, a restart's among them: the derivation of each runs
// to its end, so the runtime is let go without waiting for the card it then asks.
#[test]
fn the_asker_a_line_names_asks_its_slot_a_briefing_a_synthesis_and_a_line_taken_up_alike() {
  let runtime = tokio::runtime::Runtime::new().expect("a runtime");

  runtime.block_on(the_asker_asks_the_slot());
  runtime.shutdown_background();
}

async fn the_asker_asks_the_slot() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  // Three lines, each holding one word nothing held. The table takes each reading as its review answers it, so three
  // lines of one text would settle by code from the second on and ask no slot at all.
  *asked.answers.lock().unwrap() = vec![
    r#"{"corrections": [{"written": "Qwen이", "said": "퀜이"}]}"#.to_owned(),
    r#"{"corrections": [{"written": "Gemini가", "said": "제미나이가"}]}"#.to_owned(),
    r#"{"corrections": [{"written": "Claude를", "said": "클로드를"}]}"#.to_owned(),
  ];

  let served = served(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await), QUICK).await;
  let engine = router(Served {
    context: Arc::clone(&served.context),
    events: served.events.clone(),
    token: served.token.clone(),
  });
  let line = json!({ "voiceName": "voice-a", "text": "Qwen이 섰습니다.", "language": "ko" });
  let mut briefing = line.clone();

  briefing["chatId"] = json!(-5);
  briefing["kind"] = json!("summary");
  briefing["askedBy"] = json!("supervisor-a");

  let (status, briefed) = call(&engine, "POST", "/briefings", Some(briefing)).await;

  assert_eq!(status, StatusCode::CREATED, "{briefed}");

  let briefed = briefed["synthesisId"].as_i64().expect("its synthesis");
  let briefed = read_until(&engine, briefed, |read| read["spoken"].is_string()).await;
  let mut synthesis = line;

  synthesis["text"] = json!("Gemini가 섰습니다.");
  synthesis["askedBy"] = json!("supervisor-b");

  let (status, made) = call(&engine, "POST", "/syntheses", Some(synthesis)).await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!(made["askedBy"], "supervisor-b", "the member says who its caller said asks it: {made}");

  read_until(&engine, made["id"].as_i64().expect("an id"), |read| read["spoken"].is_string()).await;

  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(
      r#"INSERT INTO "voice_syntheses" ("id", "voice_name", "text", "language", "asked_by", "state", "created_at")
         VALUES (900, 'voice-a', 'Claude를 불렀습니다.', 'ko', 'supervisor-c', 'waiting', 0)"#,
    )
    .await
    .expect("a line a process left is written");
  store.close().await.expect("the store connection closes");
  bmo_voice::http::take_up(Arc::clone(&served.context), served.events.clone())
    .await
    .expect("the left line is taken up");
  read_until(&engine, 900, |read| read["spoken"].is_string()).await;

  let askers = asked
    .slots
    .lock()
    .unwrap()
    .iter()
    .map(|slot| slot["askedBy"].clone())
    .collect::<Vec<_>>();

  assert_eq!(briefed["askedBy"], "supervisor-a", "a briefing's asker is its synthesis's: {briefed}");
  assert_eq!(
    askers,
    [json!("supervisor-a"), json!("supervisor-b"), json!("supervisor-c")],
    "each slot is asked for the line's asker, handed on as given"
  );
}

#[tokio::test]
async fn a_send_that_ended_with_no_answer_gives_its_session_up_and_the_next_try_stands_a_new_one() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());
  let spoken = "넉스트 모델";

  *asked.answers.lock().unwrap() = vec![
    format!("{ENDED}the road answered nothing"),
    json!({
      "corrections": [
        { "written": "the", "said": "" },
        { "written": "Nuxt", "said": "넉스트" },
        { "written": "model", "said": "모델" },
      ]
    })
    .to_string(),
  ];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "the Nuxt model", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  // A second slot waits in its line and a second session is started before the try that answers.
  let read = read_within(&engine, id, 1200, |read| read["spoken"].is_string()).await;

  assert_eq!(read["spoken"], spoken, "{read}");
  assert_eq!(asked.prompts.lock().unwrap().len(), 2, "the try that did not answer is asked again");
  assert_eq!(asked.starts.lock().unwrap().len(), 2, "the next try stands on a session of its own");
  assert_eq!(
    *asked.ended.lock().unwrap(),
    ["transliterator@run:1", "transliterator@run:1"],
    "the session whose send ended with no answer is ended, and the one that answered after it"
  );

  let given_back = asked.given_back.lock().unwrap().clone();

  assert_eq!(given_back.len(), 2, "each slot is given back: {given_back:?}");
  assert_eq!(given_back[0]["outcome"], "failed", "the first as failed: {given_back:?}");
}

#[tokio::test]
async fn a_line_whose_tries_are_spent_fails_saying_why_each_try_under_a_name_of_its_own() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() = vec!["no object".to_owned(); 3];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "the Nuxt model", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["state"] == "failed").await;
  let failure = read["failure"].as_str().unwrap_or_default();

  assert!(
    failure.contains("did not stand after 3 tries") && failure.contains("held no JSON object"),
    "the failure says the tries are spent and why the last one failed: {read}"
  );
  assert_eq!(asked.prompts.lock().unwrap().len(), 3, "the policy's count of tries is asked, no more");

  let names = asked.names.lock().unwrap().clone();
  let prefix = format!("voice-synthesis-{id}-spoken-");

  assert!(names.iter().all(|name| name.starts_with(&prefix)), "{names:?}");
  assert_eq!(
    names.iter().collect::<std::collections::BTreeSet<_>>().len(),
    3,
    "each try goes out under a name no other try carries: {names:?}"
  );

  let given_back = asked.given_back.lock().unwrap().clone();

  assert_eq!(given_back.len(), 1, "the slot is given back once: {given_back:?}");
  assert_eq!(given_back[0]["outcome"], "failed", "{given_back:?}");
  assert_eq!(*asked.ended.lock().unwrap(), ["transliterator@run:1"], "and its session ended");
}

#[tokio::test]
async fn a_road_that_refuses_one_cause_on_try_after_try_ends_the_line_without_asking_its_rest() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() =
    vec![format!("{ENDED}the credit of the account is spent"); GIVEN_UP.tries as usize];

  let engine = router(served(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await), GIVEN_UP).await);
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen is up.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["state"] == "failed").await;
  let failure = read["failure"].as_str().unwrap_or_default();

  assert!(
    failure.contains(&format!("did not stand after {} tries", GIVEN_UP.same_cause_tries)),
    "the line ends on the repeats, not on its tries: {read}"
  );
  assert!(failure.contains("the credit of the account is spent"), "{failure}");
  assert!(
    failure.contains("the same cause on 2 tries running") && failure.contains("were not asked"),
    "the failure says why the rest was not asked: {failure}"
  );
  assert_eq!(
    asked.prompts.lock().unwrap().len(),
    GIVEN_UP.same_cause_tries as usize,
    "the road's third refusal is never asked"
  );

  let given_back = asked.given_back.lock().unwrap().clone();

  assert_eq!(given_back.len(), 2, "each try's slot is given back: {given_back:?}");
  assert!(
    given_back.iter().all(|given| given["outcome"] == "failed"),
    "and each as a failure: {given_back:?}"
  );
}

#[tokio::test]
async fn a_slot_the_pool_holds_back_is_asked_every_try_though_it_holds_it_for_the_same_words() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.hold.lock().unwrap() = Some("claude-01 is at its limit until two oclock.".to_owned());

  let engine = router(served(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await), GIVEN_UP).await);
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen is up.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["state"] == "failed").await;
  let failure = read["failure"].as_str().unwrap_or_default();

  assert!(
    failure.contains(&format!("did not stand after {} tries", GIVEN_UP.tries)),
    "a wait the pool says the same words about is waited out to the last try: {read}"
  );
  assert!(!failure.contains("same cause"), "{failure}");

  let slots = asked.slots.lock().unwrap().clone();

  assert_eq!(slots.len(), GIVEN_UP.tries as usize, "one slot is asked to a try: {slots:?}");
}

#[tokio::test]
async fn an_answer_that_fails_the_same_check_is_asked_every_try_for_the_model_may_mend_it() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() = vec!["no object".to_owned(); GIVEN_UP.tries as usize];

  let engine = router(served(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await), GIVEN_UP).await);
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "the Nuxt model", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["state"] == "failed").await;
  let failure = read["failure"].as_str().unwrap_or_default();

  assert!(
    failure.contains(&format!("did not stand after {} tries", GIVEN_UP.tries)),
    "the model's own miss is not the road's refusal: {read}"
  );
  assert!(!failure.contains("same cause"), "{failure}");
  assert_eq!(asked.prompts.lock().unwrap().len(), GIVEN_UP.tries as usize);
}

#[tokio::test]
async fn a_slot_the_pool_holds_back_tells_what_it_is_held_for_while_the_line_waits() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.hold.lock().unwrap() = Some(
    "Nothing can carry the work on the road it was asked on.\nclaude-01 is at its limit until two oclock."
      .to_owned(),
  );

  // The policy's own pacing, whose first try still stands in the line while the test reads it.
  let engine =
    router(served(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await), policy_pacing()).await);
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen is up.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| {
    read["waitingOn"].as_str().is_some_and(|on| on.contains("at its limit"))
  })
  .await;
  let on = read["waitingOn"].as_str().unwrap_or_default();

  assert_eq!(read["state"], "waiting", "{read}");
  assert_eq!(read["spoken"], Value::Null);
  assert_eq!(read["wait"]["on"], "words", "the line still waits on its words: {read}");
  assert!(on.contains("waits in the role's line for a slot"), "{on}");
  assert!(on.contains("Nothing can carry the work on the road it was asked on"), "{on}");
  assert!(
    read["failure"].is_null(),
    "a line the pool has not yet refused keeps its reason as its wait, not as an end: {read}"
  );
}

#[tokio::test]
async fn a_slot_never_let_in_ends_the_line_naming_what_held_it_and_asks_one_slot_to_a_try() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.hold.lock().unwrap() = Some("claude-01 is at its limit until two oclock.".to_owned());

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen is up.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["state"] == "failed").await;
  let failure = read["failure"].as_str().unwrap_or_default();

  assert!(failure.contains("did not stand after 3 tries"), "{read}");
  assert!(failure.contains("the pool did not let it in within"), "{failure}");
  assert!(failure.contains("claude-01 is at its limit"), "{failure}");

  let slots = asked.slots.lock().unwrap().clone();

  assert_eq!(slots.len(), 3, "one slot is asked to a try, and no more: {slots:?}");
  assert_eq!(
    slots
      .iter()
      .map(|slot| slot["requestKey"].as_str().unwrap_or_default())
      .collect::<std::collections::BTreeSet<_>>()
      .len(),
    3,
    "each try asks under a key of its own: {slots:?}"
  );
  assert!(
    asked.starts.lock().unwrap().is_empty(),
    "no session starts on a road that never let a slot in"
  );

  let given_back = asked.given_back.lock().unwrap().clone();

  assert_eq!(given_back.len(), 3, "each slot held back is given back: {given_back:?}");
  assert!(
    given_back
      .iter()
      .all(|given| given["outcome"] == "cancelled: not let in" && given["cancel"] == true),
    "cancelled, since no send ran on any of them: {given_back:?}"
  );
}

#[tokio::test]
async fn a_briefing_never_voiced_carries_why_on_its_member_and_is_told_with_it() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() = vec!["no object".to_owned(); 3];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let (status, taken) = call(
    &engine,
    "POST",
    "/briefings",
    Some(
      json!({ "voiceName": "voice-a", "text": "The backup finished.", "language": "ko", "chatId": 7, "kind": "summary",
        "title": "The backup", "plays": false }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{taken}");

  let id = taken["id"].as_i64().expect("an id");
  // Its end is kept and told once its three tries have failed, which takes the longer the busier the machine, so the
  // wait is on the told end itself, bounded.
  let mut told = None;

  for _ in 0..2_400 {
    let (_, page) = call(&engine, "GET", "/events?kinds=briefing.ended", None).await;

    told = page["items"]
      .as_array()
      .expect("a page")
      .iter()
      .find(|event| event["data"]["id"] == id)
      .cloned();

    if told.is_some() {
      break;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  let told = told.unwrap_or_else(|| panic!("briefing {id}'s end is not told"));
  let (_, over) = call(&engine, "GET", &format!("/briefings/{id}"), None).await;

  assert!(over["finishedAt"].is_i64(), "a told end is a kept end: {over}");
  assert_eq!(over["state"], "failed", "{over}");
  assert_eq!(
    over["text"].as_str(),
    Some("The backup finished."),
    "a briefing that was never voiced keeps its words"
  );

  let failure = over["failure"].as_str().unwrap_or_default();

  assert!(failure.contains("did not stand after 3 tries"), "{over}");

  assert_eq!(told["data"]["state"], "failed", "{told}");
  assert_eq!(
    told["data"]["failure"].as_str().unwrap_or_default(),
    failure,
    "the end an agent reads from its own wait is the end the stream tells"
  );
}

#[tokio::test]
async fn a_briefing_stopped_while_its_words_are_derived_gives_back_what_its_line_holds_of_agency() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() = vec!["no object".to_owned()];

  let agency = stand_in_agency(Arc::clone(&asked)).await;
  let engine = router(served(&scratch, Some(agency), policy_pacing()).await);
  let (status, briefing) = call(
    &engine,
    "POST",
    "/briefings",
    Some(json!({ "voiceName": "voice-a", "text": "the Nuxt model", "language": "ko", "chatId": 7, "kind": "summary", "plays": false })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");

  let id = briefing["synthesisId"].as_i64().expect("its synthesis");

  // The first try's answer failed, and the next waits the policy's seconds: the stop comes in that wait.
  read_until(&engine, id, |read| {
    read["waitingOn"].as_str().is_some_and(|on| on.contains("asked again in"))
  })
  .await;

  let (status, stopped) = call(&engine, "POST", "/briefings/stop", Some(json!({ "chatId": 7 }))).await;

  assert_eq!(status, StatusCode::OK, "{stopped}");

  let owner = format!("voice:synthesis:{id}");

  for _ in 0..400 {
    if asked.owners_released.lock().unwrap().contains(&owner) {
      return;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  panic!("{owner} was never asked to give back what it holds");
}

#[tokio::test]
async fn a_line_the_conversion_sets_is_spoken_from_it_without_a_model_being_asked() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());
  let line = "오늘 아침 브리핑입니다. 시장은 어제보다 조금 안정을 되찾았고, 투자자들은 다음 주에 나올 물가 \
    지표와 금리 전망을 기다리고 있습니다. 11월 5일 발표된 지표 가운데 소비자 물가가 가장 눈에 띄었고, \
    시장의 반응도 잠잠했습니다.";
  let settled = line.replace("11월 5일", "십일월 오일");

  // The road has no answer to give: were a send ever asked of this line, it would fail and the line with it.
  *asked.answers.lock().unwrap() = vec![];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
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
  assert_eq!(
    made["wait"]["on"], "speech",
    "the words stage is over, so the line is asked of its speech API: {made}"
  );

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["spoken"].is_string()).await;

  assert_eq!(read["spoken"], settled.as_str(), "{read}");
  assert!(
    asked.prompts.lock().unwrap().is_empty() && asked.slots.lock().unwrap().is_empty(),
    "a line the rules settled holds no slot and asks no send: {}",
    asked.slots.lock().unwrap().len()
  );

  let kept = kept(&mut store, id).await;

  assert_eq!(
    kept.converted.as_deref(),
    Some(settled.as_str()),
    "the converted line is kept with its row"
  );
  assert!(
    kept
      .changed
      .as_deref()
      .is_some_and(|held| held.contains("\"written\":\"11월\"") && held.contains("\"said\":\"십일월\"")),
    "each reading the table put in is kept: {:?}",
    kept.changed
  );
  assert_eq!(
    kept.left.as_deref(),
    Some("[]"),
    "the conversion left nothing, which is not the same as its never having run"
  );
  assert_eq!(kept.corrected, None, "no review was asked, so it corrected nothing");
  assert_eq!(kept.found, None, "nothing was refused");
  assert_eq!(kept.from.as_deref(), Some("code"), "the words the voice is handed are the rules' own");

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn a_line_the_conversion_could_not_set_is_reviewed_and_its_left_words_are_named_in_its_record() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() =
    vec![r#"{"corrections": [{"written": "Qwen이", "said": "퀜이"}]}"#.to_owned()];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  // The clock and the percent are the rules' own and go into the line by code; the name no row holds is left, so the
  // line still needs the review.
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(
      json!({ "voiceName": "voice-a", "text": "03:47에 파일을 올렸고 12%를 남겼어요. Qwen이 그 뒤에 있습니다.",
        "language": "ko" }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");
  assert_eq!(made["spoken"], Value::Null, "a word is left, so the words do not stand yet: {made}");

  let id = made["id"].as_i64().expect("an id");

  read_until(&engine, id, |read| read["spoken"].is_string()).await;

  let prompt = asked.prompts.lock().unwrap()[0].clone();

  assert!(
    prompt.contains("세시 사십칠분에 파일을 올렸고 십이퍼센트를 남겼어요. Qwen이 그 뒤에 있습니다."),
    "the review is handed the converted line, its figures said by the rules: {prompt}"
  );
  assert!(
    prompt.contains("- 03:47에: 세시 사십칠분에") && prompt.contains("- 12%를: 십이퍼센트를"),
    "the changed list tells the review what the rules wrote in place of what: {prompt}"
  );

  let kept = kept(&mut store, id).await;

  assert!(
    kept.left.as_deref().is_some_and(
      |held| held.contains("\"written\":\"Qwen이\"") && held.contains("\"reason\":\"no_rule\"")
    ),
    "the word the review was asked about is kept with the reason it was left: {:?}",
    kept.left
  );
  assert_eq!(kept.from.as_deref(), Some("review"), "the words the voice is handed are the review's");

  let chosen = store
    .fetch_one(r#"SELECT "ko" FROM "voice_names" WHERE "written" = 'Qwen'"#)
    .await
    .expect("the reading the review chose is kept");
  let read: String = chosen.get("ko");

  assert_eq!(read, "퀜", "the next line says the name by the table, with no model asked");

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn a_line_whose_answer_the_check_refuses_keeps_what_it_refused_with_its_row() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  // Every answer leaves the name in the line's own letters, which the check of a Korean line never passes.
  *asked.answers.lock().unwrap() = vec![
    r#"{"corrections": [{"written": "Qwen이", "said": "Qwen이"}]}"#
      .to_owned();
    QUICK.tries as usize
  ];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");
  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "Qwen이 섰습니다.", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["state"] == "failed").await;

  assert!(
    read["failure"].as_str().unwrap_or_default().contains("did not stand after 3 tries"),
    "{read}"
  );

  let held = store
    .fetch_one(
      format!(r#"SELECT "found", "spoken", "spoken_from" FROM "voice_syntheses" WHERE "id" = {id}"#)
        .as_str(),
    )
    .await
    .expect("the line's record is kept");
  let found: Option<String> = held.get("found");
  let spoken: Option<String> = held.get("spoken");
  let from: Option<String> = held.get("spoken_from");

  assert_eq!(
    found.as_deref(),
    Some("the spoken words hold the word \"Qwen이\", which holds a Latin letter"),
    "what the check last refused stands with the row that ended with no words"
  );
  assert_eq!(spoken, None, "no words came to stand");
  assert_eq!(from, None, "and no stage is named for words that never stood");

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn a_row_the_check_refuses_is_mended_by_the_review_and_a_row_saying_nothing_is_left() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());

  *asked.answers.lock().unwrap() = vec![
    r#"{"corrections": [{"written": "11월", "said": "십일월"}, {"written": "12일", "said": "십이일"}]}"#
      .to_owned(),
  ];

  let engine = engine(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await)).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  // `11월`'s row holds a reading the check refuses, so the conversion left the word unread. `12일`'s row says nothing in
  // Korean on the owner's word, which is a reading of its own.
  store
    .execute(
      r#"INSERT INTO "voice_names" ("written", "ko", "en", "set_at") VALUES
         ('11월', '시비뤌', '', 0), ('12일', '', '', 0)"#,
    )
    .await
    .expect("the rows are written");

  let (status, made) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-a", "text": "11월 12일 파일을 올렸어요", "language": "ko" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{made}");

  let id = made["id"].as_i64().expect("an id");
  let read = read_until(&engine, id, |read| read["spoken"].is_string()).await;

  assert_eq!(read["spoken"], "십일월 십이일 파일을 올렸어요", "{read}");

  let reading = |written: &str| format!(r#"SELECT "ko" FROM "voice_names" WHERE "written" = '{written}'"#);
  let month: String = store.fetch_one(reading("11월").as_str()).await.expect("the row stands").get("ko");
  let day: String = store.fetch_one(reading("12일").as_str()).await.expect("the row stands").get("ko");

  assert_eq!(
    month, "십일월",
    "a row whose own reading the check refuses is mended by what the review reads"
  );
  assert_eq!(day, "", "a row that says nothing in this language is left as its owner wrote it");

  store.close().await.expect("the store connection closes");
}

#[test]
fn only_a_word_the_rules_left_unread_becomes_the_tables_reading() {
  let unread = converted_with_no_names("Qwen이 42를 남기고 docs/layout에서 봤어요", Language::Ko);

  assert_eq!(
    testing::names(&unread, Language::Ko, &[
      correction("Qwen이", "퀜이"),
      correction("42를", "마흔두개"),
      correction("docs/layout에서", "디옥스 레이아웃에서"),
    ]).expect("the figure templates fill"),
    vec![("Qwen".to_owned(), "퀜".to_owned())],
    "a name nothing held is read into the table, its particle left off both sides; a figure and a path are read for
     this line alone: {:?} {}",
    unread.left,
    unread.line
  );

  // An English line's identifier is left for the review, and is no name: it names one commit and is never read again.
  let hashed = converted_with_no_names("the 7f3a90b commit", Language::En);

  assert_eq!(
    testing::names(&hashed, Language::En, &[correction("7f3a90b", "seven eff three ay nine oh bee")])
      .expect("the figure templates fill"),
    Vec::<(String, String)>::new(),
    "{}",
    hashed.line
  );
}

#[test]
fn only_a_line_whose_every_word_is_said_and_passes_the_check_is_spoken_with_no_model() {
  let nothing_left = |line: &str| convert::Converted {
    line: line.to_owned(),
    changed: vec![],
    left: vec![],
  };
  let most = bmo_voice::speech::spoken::MOST_SPOKEN;

  assert_eq!(
    settled_words(&nothing_left("오늘 백업이 끝났습니다."), Language::Ko),
    Some("오늘 백업이 끝났습니다."),
    "a line the conversion changed nothing in and left nothing in is spoken as it stands"
  );
  assert_eq!(
    settled_words(
      &convert::Converted {
        line: "백업이 끝났습니다.".to_owned(),
        changed: vec![change("Qwen", "퀜", Rule::Name)],
        left: vec![],
      },
      Language::Ko,
    ),
    Some("백업이 끝났습니다."),
    "a line it changed is settled by the change"
  );
  assert_eq!(
    settled_words(&nothing_left("백업이 끝났습니다. Qwen."), Language::Ko,),
    None,
    "a word nothing settled is left in the line, so the line is not speakable yet"
  );
  assert_eq!(
    settled_words(
      &convert::Converted {
        line: "백업이 끝났습니다.".to_owned(),
        changed: vec![],
        left: vec![Left {
          written: "Qwen".to_owned(),
          reason: Reason::NoRule
        }],
      },
      Language::Ko,
    ),
    None,
    "a word the conversion left asks the review whatever the rest of the line"
  );
  assert_eq!(
    settled_words(&nothing_left(&"가".repeat(most + 1)), Language::Ko),
    None,
    "words past the bound every line is spoken within go to the review, which answers them within it"
  );
  assert_eq!(
    settled_words(&nothing_left("The backup finished."), Language::En),
    Some("The backup finished."),
    "an English line with no figure and no row to apply says its own words"
  );
}

#[tokio::test]
async fn what_the_syntheses_an_earlier_process_left_hold_is_given_back_by_their_owners() {
  let scratch = Scratch::new().await;
  let asked = Arc::new(Asked::default());
  let served = served(&scratch, Some(stand_in_agency(Arc::clone(&asked)).await), QUICK).await;
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");

  store
    .execute(
      r#"INSERT INTO "voice_syntheses" ("id", "voice_name", "text", "spoken", "language", "state", "created_at")
         VALUES (910, 'voice-a', 'Left.', NULL, 'ko', 'waiting', 0),
                (911, 'voice-a', 'Done.', '끝.', 'ko', 'done', 0)"#,
    )
    .await
    .expect("the lines a process left are written");
  asked.slots.lock().unwrap().push(json!({ "owner": "voice:synthesis:910" }));

  let agency = served.context.units.agency.as_ref().expect("an agency is named");
  let given = bmo_voice::speech::spoken::give_back_left(agency, &served.context.db).await;

  assert_eq!(given, 1, "the slot the left synthesis asked is given back");
  assert_eq!(
    *asked.owners_released.lock().unwrap(),
    ["voice:synthesis:910"],
    "only an unfinished synthesis's owner is asked to give back what it holds"
  );
  assert!(asked.given_back.lock().unwrap().is_empty(), "no slot is given back by its token");

  store.close().await.expect("the store connection closes");
}

#[tokio::test]
async fn a_spoken_road_names_its_provider_and_its_model_together() {
  let scratch = Scratch::new().await;
  let base = format!(
    r#"listen = "127.0.0.1:0"
address = "http://127.0.0.1:0"
token_file = "voice.token"
database = "{}"
data_root = "{}"

[units.node]
address = "http://[::1]:9"

[units.arbiter]
address = "http://[::1]:9"

[units.web]
address = "http://[::1]:9"

[spoken]
"#,
    address_of(&scratch.name),
    scratch.root.display()
  );
  let read = |name: &str, road: &str| {
    let path = scratch.root.join("env").join(name);

    std::fs::write(&path, format!("{base}{road}")).expect("the settings are written");
    Settings::read(&path)
  };

  let alone = read("alone.toml", "provider = \"deepseek\"\n");

  assert!(
    alone.as_ref().is_err_and(|why| why.0.contains("provider and model together")),
    "a provider alone does not stand: {alone:?}"
  );

  let whole = read("whole.toml", "provider = \"deepseek\"\nmodel = \"deepseek-flash\"\n")
    .expect("a whole road stands");

  assert_eq!(whole.spoken.provider.as_deref(), Some("deepseek"));
  assert_eq!(whole.spoken.model.as_deref(), Some("deepseek-flash"));

  let neither = read("neither.toml", "").expect("no road stands, the role's order picking");

  assert_eq!(neither.spoken.role, "transliterator");
}

// A line a stopped process left goes on: its derivation or its card waits however long it takes, so the runtime is let
// go without waiting for what was taken up.
#[test]
fn the_lines_a_stopped_process_left_are_taken_up_as_the_next_starts() {
  let runtime = tokio::runtime::Runtime::new().expect("a runtime");

  runtime.block_on(takes_up_left_lines());
  runtime.shutdown_background();
}

async fn takes_up_left_lines() {
  let scratch = Scratch::new().await;
  let served = served(&scratch, None, policy_pacing()).await;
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
                (902, 'voice-a', 'Qwen is up.', NULL, 'ko', 'waiting', 0),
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

  let deriving = read_until(&engine, 902, |read| {
    read["waitingOn"].as_str().is_some_and(|on| on.contains("no agency is named"))
  })
  .await;

  assert_eq!(deriving["state"], "waiting", "a line with no spoken words has them derived: {deriving}");

  // A line an earlier process left carries no conversion of this one's: it is converted again as it is taken up, and
  // where the rules settle every word of it its own words are spoken, with no agency named anywhere.
  let settled = read_until(&engine, 903, |read| read["spoken"].is_string()).await;

  assert_eq!(
    settled["spoken"], "오늘 백업이 끝났습니다.",
    "a left line the rules settle needs no model and no agency: {settled}"
  );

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
