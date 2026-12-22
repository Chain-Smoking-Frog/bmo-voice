//! The briefings (`docs/boundary-api.md`, 「Briefings」): a line spoken for a room is taken in at once and kept with
//! its room and its line, its end is told on the event stream, a summary's line is named after it, a full reading
//! names its line and keeps it, and the page narrows by room, line and kind; a voice of a retired engine is never
//! spoken; a caller's key takes a line in once; and a stop ends every briefing of a room, or of every room, that has
//! not ended and tells it; a stop of one kind leaves the other going and tells its kind; and switching the briefings
//! off ends a waiting line and a speaking one of either kind alike, neither of which plays or is spoken afterwards.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bmo_voice::context::{Clocks, Context};
use bmo_voice::events::Events;
use bmo_voice::http::{Served, router};
use bmo_voice::settings::Settings;
use bmo_voice::units::Units;
use serde_json::{Value, json};
use sqlx::postgres::PgConnection;
use sqlx::{Connection, Executor};
use tower::ServiceExt;

use super::scratch::{Scratch, address_of};

pub(crate) const TOKEN: &str = "a-test-token";
const ROOM: i64 = -500;
/// Spoken words a Korean voice says as they stand, given beside each line so none waits on a derivation.
pub(crate) const SPOKEN: &str = "백업이 끝났습니다.";

/// A line written straight into the store with its spoken words standing, no emotion, key or asker, as no route took
/// it in.
pub(crate) fn left_line<'a>(
  voice_name: &'a str,
  text: &'a str,
  language: &'a str,
) -> bmo_voice::store::syntheses::Asked<'a> {
  bmo_voice::store::syntheses::Asked {
    voice_name,
    text,
    spoken: Some(SPOKEN),
    language,
    emotion: None,
    key: None,
    asked_by: None,
    at: 0,
  }
}

/// Written words with a word the rules cannot set, given with no spoken ones: the line is spoken on its converted
/// words, that word left as it is written.
const UNSET: &str = "Qwen is up.";

/// The declaration of a voice the speech API at `at` speaks.
fn declaration(at: std::net::SocketAddr) -> String {
  format!(
    "engine = \"openai-speech\"\n\n[speech]\naddress = \"http://{at}\"\nmodel = \"model-a\"\nvoice = \"tester\"\n"
  )
}

/// A stand-in speech API that answers no line, so a line asked of it stays `speaking` until something ends it.
async fn silent_speech_api() -> std::net::SocketAddr {
  let router =
    axum::Router::new().route("/v1/audio/speech", axum::routing::post(std::future::pending::<StatusCode>));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  at
}

/// The engine's routes on the scratch store, with one voice whose speech API is out of reach, so every line in it
/// fails to be spoken; one, `voice-b`, whose speech API answers no line; and one, `voice-c`,
/// whose folder declares no engine, as a retired voice's does.
async fn engine(scratch: &Scratch) -> axum::Router {
  router(served(scratch).await)
}

/// What the engine's routes stand on, as `engine` builds it.
async fn served(scratch: &Scratch) -> Served {
  served_with(scratch, None, None, Clocks::default()).await
}

/// What the engine's routes stand on, as `served` builds it, the clocks that end a synthesis the ones `clocks` sets.
pub(crate) async fn served_with(
  scratch: &Scratch,
  master: Option<std::net::SocketAddr>,
  node: Option<std::net::SocketAddr>,
  clocks: Clocks,
) -> Served {
  let master = master.map_or_else(|| "[::1]:9".to_owned(), |at| at.to_string());
  let node = node.map_or_else(|| "[::1]:9".to_owned(), |at| at.to_string());
  let settings_path = scratch.root.join("env").join("voice.toml");
  let settings = format!(
    r#"listen = "127.0.0.1:0"
address = "http://127.0.0.1:0"
token_file = "voice.token"
database = "{}"
data_root = "{}"

[units.node]
address = "http://{node}"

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
  let voices = settings.voice_folder().join("voices");
  let outside = scratch.root.join("elsewhere").join("voice-a");

  let unreached = std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 9));

  for (folder, at) in [(&outside, unreached), (&voices.join("voice-b"), silent_speech_api().await)] {
    std::fs::create_dir_all(folder).expect("the voice folder is made");
    std::fs::write(folder.join("voice.toml"), declaration(at)).expect("the voice is declared");
  }

  std::fs::create_dir_all(voices.join("voice-c")).expect("the retired voice's folder is made");
  db.execute_unprepared(&format!(
    r#"INSERT INTO "voices" ("name", "checkpoint", "reference", "cfg", "steps", "set_at")
       VALUES ('voice-a', '{}', '', 0, 0, 0), ('voice-c', '{}', 'reference/voice-c.wav', 2.0, 10, 0)"#,
    outside.display(),
    voices.join("voice-c").display()
  ))
  .await
  .expect("the voices are written");

  db.execute_unprepared(&format!(
    r#"INSERT INTO "voices" ("name", "checkpoint", "reference", "cfg", "steps", "set_at")
       VALUES ('voice-b', '{}', '{}', 2.0, 10, 0)"#,
    voices.join("voice-b").display(),
    voices.join("reference/voice-b.wav").display()
  ))
  .await
  .expect("the voice under the root is written");

  let units = Units::new(&settings).expect("the units are named");
  let context = Context {
    settings,
    db: db.clone(),
    units,
    waits: Default::default(),
    reads: Default::default(),
    transcription_reads: Default::default(),
    transcribing: Default::default(),
    clocks,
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

use sea_orm::ConnectionTrait;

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

pub(crate) async fn ended(engine: &axum::Router, id: i64) -> Value {
  for _ in 0..400 {
    let (_, briefing) = call(engine, "GET", &format!("/briefings/{id}"), None).await;

    if briefing["finishedAt"].is_i64() {
      return briefing;
    }

    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  panic!("briefing {id} never ended");
}

#[tokio::test]
async fn a_summary_is_taken_in_at_once_its_end_is_told_and_its_line_is_named_after_it() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let (status, briefing) = call(
    &engine,
    "POST",
    "/briefings",
    Some(
      json!({ "voiceName": "voice-a", "text": "The backup finished.", "spoken": SPOKEN, "language": "ko", "chatId": ROOM, "kind": "summary",
      "title": "The backup", "plays": false }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{briefing}");
  assert_eq!(briefing["state"], "waiting");
  assert_eq!(briefing["chatId"], ROOM);
  assert_eq!(briefing["messageId"], Value::Null);
  assert_eq!(briefing["awaitsLine"], true);
  assert_eq!(briefing["plays"], false);
  assert_eq!(briefing["title"], "The backup");
  assert!(briefing["synthesisId"].is_i64());

  let id = briefing["id"].as_i64().expect("an id");
  let over = ended(&engine, id).await;

  assert_eq!(over["state"], "failed", "no speech API speaks it: {over}");

  let (status, _) = call(&engine, "GET", &format!("/briefings/{id}/sound"), None).await;

  assert_eq!(status, StatusCode::NOT_FOUND);

  let (status, named) =
    call(&engine, "POST", &format!("/briefings/{id}/line"), Some(json!({ "messageId": 7 }))).await;

  assert_eq!(status, StatusCode::OK, "{named}");
  assert_eq!(named["messageId"], 7);
  assert_eq!(named["awaitsLine"], false);

  let (_, page) =
    call(&engine, "GET", "/events?kinds=briefing.created,briefing.ended,briefing.changed", None).await;
  let kinds: Vec<&str> = page["items"]
    .as_array()
    .expect("a page")
    .iter()
    .filter_map(|event| event["kind"].as_str())
    .collect();

  assert_eq!(kinds, ["briefing.created", "briefing.ended", "briefing.changed"]);
}

// "a speech is taken in before its line stands, its line is named once it went out, and the page and the stop
// narrow to its kind"
#[tokio::test]
async fn a_speech_awaits_its_line_and_its_kind_narrows_the_page_and_the_stop() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let (status, speech) = call(
    &engine,
    "POST",
    "/briefings",
    Some(json!({ "voiceName": "voice-a", "text": "Hello, everyone.", "spoken": SPOKEN, "language": "ko", "chatId": ROOM, "kind": "speech" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED, "{speech}");
  assert_eq!(speech["kind"], "speech");
  assert_eq!(speech["messageId"], Value::Null);
  assert_eq!(speech["awaitsLine"], true);
  assert_eq!(speech["plays"], true);

  let id = speech["id"].as_i64().expect("an id");
  let (status, named) =
    call(&engine, "POST", &format!("/briefings/{id}/line"), Some(json!({ "messageId": 21 }))).await;

  assert_eq!(status, StatusCode::OK, "{named}");
  assert_eq!(named["messageId"], 21);
  assert_eq!(named["awaitsLine"], false);

  let (_, summary) = call(
    &engine,
    "POST",
    "/briefings",
    Some(json!({ "voiceName": "voice-a", "text": "A gist.", "spoken": SPOKEN, "language": "ko", "chatId": ROOM, "kind": "summary" })),
  )
  .await;
  let (_, page) = call(&engine, "GET", &format!("/briefings?chatId={ROOM}&kind=speech"), None).await;
  let items = page["items"].as_array().expect("a page");

  assert_eq!(items.len(), 1, "{page}");
  assert_eq!(items[0]["id"], id);

  let (status, stopped) =
    call(&engine, "POST", "/briefings/stop", Some(json!({ "chatId": ROOM, "kind": "speech" }))).await;

  assert_eq!(status, StatusCode::OK, "{stopped}");

  let summary = call(&engine, "GET", &format!("/briefings/{}", summary["id"]), None).await.1;

  assert_ne!(summary["state"], "stopped", "a stop of speeches leaves a summary: {summary}");
}

#[tokio::test]
async fn a_full_reading_names_its_line_keeps_it_and_the_page_narrows_to_it() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let asked = |message: Value| {
    json!({ "voiceName": "voice-a", "text": "The whole line, read out.", "spoken": SPOKEN, "language": "ko", "chatId": ROOM, "messageId": message,
      "kind": "full" })
  };
  let (status, _) = call(&engine, "POST", "/briefings", Some(asked(Value::Null))).await;

  assert_eq!(status, StatusCode::BAD_REQUEST, "a full reading names its line");

  let (status, full) = call(&engine, "POST", "/briefings", Some(asked(json!(11)))).await;

  assert_eq!(status, StatusCode::CREATED, "{full}");
  assert_eq!(full["awaitsLine"], false);
  assert_eq!(full["plays"], true);

  let id = full["id"].as_i64().expect("an id");
  let (status, refused) =
    call(&engine, "POST", &format!("/briefings/{id}/line"), Some(json!({ "messageId": 12 }))).await;

  assert_eq!(status, StatusCode::CONFLICT);
  assert_eq!(refused["code"], "conflict");

  let (status, _) = call(
    &engine,
    "POST",
    "/briefings",
    Some(json!({ "voiceName": "voice-a", "text": "Another room.", "spoken": SPOKEN, "language": "ko", "chatId": 9, "kind": "summary" })),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED);

  let (_, page) =
    call(&engine, "GET", &format!("/briefings?chatId={ROOM}&messageId=11&kind=full"), None).await;
  let items = page["items"].as_array().expect("a page");

  assert_eq!(items.len(), 1, "{page}");
  assert_eq!(items[0]["id"], id);

  let (_, all) = call(&engine, "GET", "/briefings?limit=1", None).await;

  assert_eq!(all["more"], true);
  assert!(all["items"][0]["id"].as_i64() > Some(id), "newest first: {all}");

  let (status, refused) = call(
    &engine,
    "POST",
    "/briefings",
    Some(json!({ "voiceName": "voice-a", "text": "x", "chatId": ROOM, "kind": "summary", "emotion": "no-such" })),
  )
  .await;

  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
  assert_eq!(refused["code"], "unknown-emotion");

  let (status, _) = call(
    &engine,
    "POST",
    "/briefings",
    Some(json!({ "voiceName": "no-voice", "text": "x", "chatId": ROOM, "kind": "summary" })),
  )
  .await;

  assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_retired_voice_is_listed_as_such_and_never_spoken() {
  let scratch = Scratch::new().await;
  let served = served(&scratch).await;
  let fish = served.context.settings.voice_folder().join("voices").join("voice-d");

  std::fs::create_dir_all(&fish).expect("the fish voice's folder is made");
  std::fs::write(fish.join("voice.toml"), "engine = \"fish-s2-pro\"\n").expect("the voice is declared");
  served
    .context
    .db
    .execute_unprepared(&format!(
      r#"INSERT INTO "voices" ("name", "checkpoint", "reference", "cfg", "steps", "set_at")
         VALUES ('voice-d', '{}', '', 0, 0, 0)"#,
      fish.display()
    ))
    .await
    .expect("the fish voice is written");

  let engine = router(served);
  let listed = async |name: &str| {
    let (_, voice) = call(&engine, "GET", &format!("/voices/{name}"), None).await;

    (voice["engine"].clone(), voice["served"].clone())
  };

  assert_eq!(listed("voice-b").await, (json!("openai-speech"), json!(true)));

  for (name, its_engine) in [("voice-c", "voxcpm2"), ("voice-d", "fish-s2-pro")] {
    assert_eq!(listed(name).await, (json!(its_engine), json!(false)));

    for (path, body) in [
      ("/syntheses", json!({ "voiceName": name, "text": "A line." })),
      (
        "/briefings",
        json!({ "voiceName": name, "text": "A line.", "chatId": ROOM, "kind": "summary" }),
      ),
    ] {
      let (status, refused) = call(&engine, "POST", path, Some(body)).await;

      assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {refused}");
      assert_eq!(refused["code"], "retired-voice", "{path}: {refused}");
    }
  }
}

#[tokio::test]
async fn a_key_takes_a_line_in_once_until_it_fails() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let line = |text: &str| json!({ "voiceName": "voice-b", "text": text, "spoken": SPOKEN, "language": "ko", "key": "research:7:ko" });
  let (status, first) = call(&engine, "POST", "/syntheses", Some(line("The first asking."))).await;

  assert_eq!(status, StatusCode::CREATED, "{first}");
  assert_eq!(first["key"], "research:7:ko");

  // Asked again with the same key while the first waits: the first answers, whatever else the body says.
  let (status, again) = call(&engine, "POST", "/syntheses", Some(line("Another text."))).await;

  assert_eq!(status, StatusCode::OK, "{again}");
  assert_eq!(again["id"], first["id"]);
  assert_eq!(again["text"], "The first asking.");

  // Once the one holding the key has failed, the key takes a new one in.
  let mut store = PgConnection::connect(&address_of(&scratch.name)).await.expect("the store answers");
  store
    .execute(
      format!(r#"UPDATE "voice_syntheses" SET "state" = 'failed' WHERE "id" = {}"#, first["id"]).as_str(),
    )
    .await
    .expect("the synthesis is failed");
  store.close().await.expect("the store connection closes");

  let (status, renewed) = call(&engine, "POST", "/syntheses", Some(line("After the failure."))).await;

  assert_eq!(status, StatusCode::CREATED, "{renewed}");
  assert_ne!(renewed["id"], first["id"]);

  // Two at once take in one between them.
  let (one, two) = tokio::join!(
    call(
      &engine,
      "POST",
      "/syntheses",
      Some(json!({ "voiceName": "voice-b", "text": "x", "spoken": SPOKEN, "language": "ko", "key": "k2" }))
    ),
    call(
      &engine,
      "POST",
      "/syntheses",
      Some(json!({ "voiceName": "voice-b", "text": "x", "spoken": SPOKEN, "language": "ko", "key": "k2" }))
    ),
  );

  assert_eq!(one.1["id"], two.1["id"], "{} {}", one.1, two.1);
  assert_eq!([one.0, two.0].iter().filter(|status| **status == StatusCode::CREATED).count(), 1);

  let (status, refused) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(json!({ "voiceName": "voice-b", "text": "x", "spoken": SPOKEN, "language": "ko", "key": "  " })),
  )
  .await;

  assert_eq!((status, refused["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad-request")));
}

#[tokio::test]
async fn a_line_is_taken_in_within_its_bounds_and_refused_past_them() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let words = |count: usize| "가".repeat(count);
  let synthesis = |text: String, spoken: String| json!({ "voiceName": "voice-b", "text": text, "spoken": spoken, "language": "ko" });
  let briefing = |text: String, spoken: String| json!({ "voiceName": "voice-a", "text": text, "spoken": spoken, "language": "ko", "chatId": ROOM, "kind": "summary" });

  // At the bounds, a synthesis and a briefing are taken in.
  let (status, taken) =
    call(&engine, "POST", "/syntheses", Some(synthesis(words(10_000), words(30_000)))).await;

  assert_eq!(status, StatusCode::CREATED, "{taken}");

  let (status, taken) =
    call(&engine, "POST", "/briefings", Some(briefing(words(10_000), words(30_000)))).await;

  assert_eq!(status, StatusCode::CREATED, "{taken}");

  // Past either, each is refused before anything is taken in.
  for (path, body) in [
    ("/syntheses", synthesis(words(10_001), SPOKEN.to_owned())),
    ("/syntheses", synthesis("x".to_owned(), words(30_001))),
    ("/briefings", briefing(words(10_001), SPOKEN.to_owned())),
    ("/briefings", briefing("x".to_owned(), words(30_001))),
  ] {
    let (status, refused) = call(&engine, "POST", path, Some(body)).await;

    assert_eq!(
      (status, refused["code"].as_str()),
      (StatusCode::BAD_REQUEST, Some("bad-request")),
      "{path} {refused}"
    );
  }
}

#[tokio::test]
async fn a_key_takes_a_briefing_in_once_and_a_plain_synthesis_key_is_a_conflict() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let briefing = || {
    json!({ "voiceName": "voice-b", "text": "The backup finished.", "spoken": SPOKEN, "language": "ko", "chatId": ROOM,
            "kind": "summary", "key": "research:9:ko" })
  };
  let (status, first) = call(&engine, "POST", "/briefings", Some(briefing())).await;

  assert_eq!(status, StatusCode::CREATED, "{first}");

  let (status, again) = call(&engine, "POST", "/briefings", Some(briefing())).await;

  assert_eq!(status, StatusCode::OK, "{again}");
  assert_eq!(again["id"], first["id"]);

  let (status, _) = call(
    &engine,
    "POST",
    "/syntheses",
    Some(
      json!({ "voiceName": "voice-b", "text": "x", "spoken": SPOKEN, "language": "ko", "key": "plain" }),
    ),
  )
  .await;

  assert_eq!(status, StatusCode::CREATED);

  let (status, refused) = call(
    &engine,
    "POST",
    "/briefings",
    Some(
      json!({ "voiceName": "voice-b", "text": "x", "spoken": SPOKEN, "language": "ko", "chatId": ROOM, "kind": "summary",
                 "key": "plain" }),
    ),
  )
  .await;

  assert_eq!(
    (status, refused["code"].as_str()),
    (StatusCode::CONFLICT, Some("conflict")),
    "{refused}"
  );
}

#[tokio::test]
async fn a_stop_ends_a_rooms_waiting_briefings_and_tells_it() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let briefing = |room: i64, key: &str| {
    json!({ "voiceName": "voice-b", "text": UNSET, "language": "ko", "chatId": room,
            "kind": "summary", "key": key })
  };
  let (_, here) = call(&engine, "POST", "/briefings", Some(briefing(ROOM, "stop:here"))).await;
  let (_, there) = call(&engine, "POST", "/briefings", Some(briefing(9, "stop:there"))).await;
  let (here_id, there_id) = (here["id"].as_i64().expect("an id"), there["id"].as_i64().expect("an id"));

  let (_, read) = call(&engine, "GET", &format!("/syntheses/{}", here["synthesisId"]), None).await;

  assert_eq!((&read["state"], &read["wait"]["on"]), (&json!("speaking"), &json!("speech")), "{read}");

  let (status, stopped) = call(&engine, "POST", "/briefings/stop", Some(json!({ "chatId": ROOM }))).await;

  assert_eq!(status, StatusCode::OK, "{stopped}");
  assert_eq!(stopped["more"], false);
  assert_eq!(stopped["items"].as_array().map(Vec::len), Some(1), "{stopped}");
  assert_eq!(stopped["items"][0]["id"], here_id);
  assert_eq!(stopped["items"][0]["state"], "stopped");
  assert!(stopped["items"][0]["finishedAt"].is_i64());

  let (_, other) = call(&engine, "GET", &format!("/briefings/{there_id}"), None).await;

  assert_eq!(other["state"], "speaking", "another room's briefing goes on: {other}");

  let (_, synthesis) = call(&engine, "GET", &format!("/syntheses/{}", here["synthesisId"]), None).await;

  assert_eq!((synthesis["state"].as_str(), &synthesis["waitingOn"]), (Some("stopped"), &Value::Null));

  let (status, _) = call(&engine, "GET", &format!("/briefings/{here_id}/sound"), None).await;

  assert_eq!(status, StatusCode::NOT_FOUND);

  // Its key stays held: asked again, the stopped briefing answers and nothing is spoken anew.
  let (status, again) = call(&engine, "POST", "/briefings", Some(briefing(ROOM, "stop:here"))).await;

  assert_eq!(
    (status, &again["id"], again["state"].as_str()),
    (StatusCode::OK, &json!(here_id), Some("stopped"))
  );

  // A stop naming no room ends every room's, and a briefing already stopped is not stopped twice.
  let (_, everywhere) = call(&engine, "POST", "/briefings/stop", Some(json!({}))).await;
  let ids: Vec<&Value> =
    everywhere["items"].as_array().expect("a page").iter().map(|one| &one["id"]).collect();

  assert_eq!(ids, [&json!(there_id)], "{everywhere}");

  let (_, page) =
    call(&engine, "GET", "/events?kinds=synthesis.ended,briefing.ended,briefings.stopped", None).await;
  let told: Vec<(String, Value)> = page["items"]
    .as_array()
    .expect("a page")
    .iter()
    .map(|event| (event["kind"].as_str().unwrap_or_default().to_owned(), event["data"].clone()))
    .collect();
  let kinds: Vec<&str> = told.iter().map(|(kind, _)| kind.as_str()).collect();

  assert_eq!(
    kinds,
    [
      "synthesis.ended",
      "briefing.ended",
      "briefings.stopped",
      "synthesis.ended",
      "briefing.ended",
      "briefings.stopped"
    ]
  );
  assert_eq!(told[1].1["state"], "stopped");
  assert_eq!(told[2].1, json!({ "chatId": ROOM, "kind": null, "briefingIds": [here_id] }));
  assert_eq!(told[5].1, json!({ "chatId": null, "kind": null, "briefingIds": [there_id] }));
}

#[tokio::test]
async fn a_stop_naming_a_kind_no_briefing_has_is_refused() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let (status, refused) = call(&engine, "POST", "/briefings/stop", Some(json!({ "kind": "song" }))).await;

  assert_eq!(
    (status, refused["code"].as_str()),
    (StatusCode::BAD_REQUEST, Some("bad-request")),
    "{refused}"
  );
}

#[tokio::test]
async fn a_stop_of_summaries_leaves_a_waiting_full_reading_going_and_tells_its_kind() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;
  let briefing = |kind: &str| {
    json!({ "voiceName": "voice-b", "text": UNSET, "language": "ko", "chatId": ROOM,
            "messageId": 7, "kind": kind, "key": format!("kind:{kind}") })
  };
  let (_, summary) = call(&engine, "POST", "/briefings", Some(briefing("summary"))).await;
  let (_, full) = call(&engine, "POST", "/briefings", Some(briefing("full"))).await;
  let (summary_id, full_id) = (summary["id"].as_i64().expect("an id"), full["id"].as_i64().expect("an id"));

  let (status, stopped) =
    call(&engine, "POST", "/briefings/stop", Some(json!({ "chatId": ROOM, "kind": "summary" }))).await;
  let ids: Vec<&Value> =
    stopped["items"].as_array().expect("a page").iter().map(|one| &one["id"]).collect();

  assert_eq!((status, ids), (StatusCode::OK, vec![&json!(summary_id)]), "{stopped}");

  // The full reading goes on: it is still asked of its speech API after the stop.
  let (_, read) = call(&engine, "GET", &format!("/syntheses/{}", full["synthesisId"]), None).await;

  assert_eq!((&read["state"], &read["wait"]["on"]), (&json!("speaking"), &json!("speech")), "{read}");

  let (_, kept) = call(&engine, "GET", &format!("/briefings/{full_id}"), None).await;

  assert_eq!(kept["state"], "speaking", "{kept}");

  let (_, page) = call(&engine, "GET", "/events?kinds=briefing.ended,briefings.stopped", None).await;
  let told: Vec<(&str, &Value)> = page["items"]
    .as_array()
    .expect("a page")
    .iter()
    .map(|event| (event["kind"].as_str().unwrap_or_default(), &event["data"]))
    .collect();

  assert_eq!(told.len(), 2, "{page}");
  assert_eq!((told[0].0, &told[0].1["id"]), ("briefing.ended", &json!(summary_id)));
  assert_eq!(
    told[1],
    (
      "briefings.stopped",
      &json!({ "chatId": ROOM, "kind": "summary", "briefingIds": [summary_id] })
    )
  );
}

#[tokio::test]
async fn switching_off_stops_a_speaking_summary_and_a_waiting_full_reading_and_neither_plays_afterwards() {
  let scratch = Scratch::new().await;
  let served = served(&scratch).await;
  let engine = router(served.clone());
  let briefing = |room: i64, kind: &str, text: &str, spoken: Option<&str>| {
    json!({ "voiceName": "voice-b", "text": text, "spoken": spoken, "language": "ko", "chatId": room,
            "messageId": 7, "kind": kind })
  };
  let asked = briefing(ROOM, "summary", "The backup finished.", Some(SPOKEN));
  let (_, speaking) = call(&engine, "POST", "/briefings", Some(asked)).await;
  let (_, waiting) = call(&engine, "POST", "/briefings", Some(briefing(9, "full", UNSET, None))).await;
  let ids = [speaking["id"].clone(), waiting["id"].clone()];

  // Both are asked of a speech API that never answers.
  for (id, state, on) in [(&speaking, "speaking", "speech"), (&waiting, "speaking", "speech")] {
    let (_, read) = call(&engine, "GET", &format!("/syntheses/{}", id["synthesisId"]), None).await;

    assert_eq!((&read["state"], &read["wait"]["on"]), (&json!(state), &json!(on)), "{read}");
  }

  // Switching the briefings off, naming no kind, stops every room's of every kind.
  let (status, stopped) = call(&engine, "POST", "/briefings/stop", Some(json!({}))).await;

  assert_eq!(status, StatusCode::OK, "{stopped}");

  let items = stopped["items"].as_array().expect("a page");

  assert_eq!(items.iter().map(|one| one["id"].clone()).collect::<Vec<_>>(), ids, "{stopped}");
  assert!(
    items.iter().all(|one| one["state"] == "stopped" && one["finishedAt"].is_i64()),
    "{stopped}"
  );

  // Neither is done, neither serves a sound, and the only ends told are the stop's.
  for id in &ids {
    let (_, read) = call(&engine, "GET", &format!("/briefings/{id}"), None).await;
    let (status, _) = call(&engine, "GET", &format!("/briefings/{id}/sound"), None).await;

    assert_eq!((read["state"].as_str(), status), (Some("stopped"), StatusCode::NOT_FOUND), "{read}");
  }

  let (_, page) = call(&engine, "GET", "/events?kinds=briefing.ended,briefings.stopped", None).await;
  let told: Vec<(&str, &Value)> = page["items"]
    .as_array()
    .expect("a page")
    .iter()
    .map(|event| (event["kind"].as_str().unwrap_or_default(), &event["data"]))
    .collect();

  assert_eq!(told.len(), 3, "{page}");
  assert!(
    told[..2]
      .iter()
      .all(|(kind, data)| *kind == "briefing.ended" && data["state"] == "stopped"),
    "{page}"
  );
  assert_eq!(
    told[2],
    ("briefings.stopped", &json!({ "chatId": null, "kind": null, "briefingIds": ids }))
  );

  // Switched on again, or started afresh, the engine takes up no line that was stopped.
  let taken = bmo_voice::http::take_up(Arc::clone(&served.context), served.events.clone())
    .await
    .expect("the unspoken lines are read");

  assert_eq!(taken, 0);
}

#[test]
fn a_reader_naming_no_cursor_starts_a_page_at_the_oldest_kept_and_a_stream_at_the_newest() {
  use bmo_voice::http::event_start;

  assert_eq!(event_start(Some(41), false, Some(10), Some(50)), 41, "a cursor named is the start");
  assert_eq!(event_start(Some(41), true, Some(10), Some(50)), 41);
  assert_eq!(
    event_start(None, true, Some(1200), Some(2199)),
    1199,
    "a page replays from the oldest kept"
  );
  assert_eq!(
    event_start(None, false, Some(1200), Some(2199)),
    2199,
    "a stream carries the live ones only"
  );
  assert_eq!(event_start(None, true, None, None), 0, "nothing kept yet");
  assert_eq!(event_start(None, false, None, None), 0);
}

#[tokio::test]
async fn a_briefing_whose_voice_is_gone_as_it_is_taken_up_ends_failed_and_is_told() {
  use bmo_voice::store::{self, syntheses::Taken};
  use bmo_voice::wire::BriefingKind;

  let scratch = Scratch::new().await;
  let served = served(&scratch).await;
  let context = Arc::clone(&served.context);
  let db = &context.db;
  let Taken::New(synthesis_id) = store::syntheses::insert(db, &left_line("voice-gone", "Gone.", "ko"))
    .await
    .expect("the store answers")
  else {
    panic!("a new synthesis is taken in");
  };
  let id = store::briefings::insert(
    db,
    &store::briefings::Taken {
      chat_id: ROOM,
      message_id: None,
      kind: BriefingKind::Summary,
      title: None,
      synthesis_id,
      plays: true,
      at: 0,
    },
  )
  .await
  .expect("the briefing a process left is written");
  let taken = bmo_voice::http::take_up(Arc::clone(&context), served.events.clone())
    .await
    .expect("the left lines are read");

  assert_eq!(taken, 0, "a line whose voice is gone is not spoken");

  let engine = router(served);
  let (_, page) = call(&engine, "GET", "/events?kinds=synthesis.ended,briefing.ended", None).await;
  let told: Vec<(&str, i64, &str)> = page["items"]
    .as_array()
    .expect("a page")
    .iter()
    .map(|event| {
      (
        event["kind"].as_str().unwrap_or_default(),
        event["data"]["id"].as_i64().unwrap_or_default(),
        event["data"]["state"].as_str().unwrap_or_default(),
      )
    })
    .collect();

  assert_eq!(
    told,
    [("synthesis.ended", synthesis_id, "failed"), ("briefing.ended", id, "failed")],
    "{page}"
  );
}

#[tokio::test]
async fn a_voice_whose_engine_file_does_not_read_is_refused_naming_it_and_no_engine_is_guessed() {
  let scratch = Scratch::new().await;
  let served = served(&scratch).await;
  let file = served.context.settings.voice_folder().join("voices").join("voice-b/voice.toml");

  std::fs::write(&file, "engine = [").expect("the file is spoiled");

  let engine = router(served);

  for path in ["/voices/voice-b", "/voices"] {
    let (status, refused) = call(&engine, "GET", path, None).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {refused}");
    assert_eq!(refused["code"], "failed", "{path}: {refused}");
    assert!(
      refused["error"].as_str().is_some_and(|why| why.contains(&file.display().to_string())),
      "{path}: {refused}"
    );
  }
}

// A line a stopped process left with no language recorded, or one the spoken words do not know, fails naming that,
// and is never spoken in its voice's language.
#[tokio::test]
async fn a_line_taken_up_with_no_language_or_an_unknown_one_fails_naming_it() {
  use bmo_voice::store::{self, syntheses::Taken};

  let scratch = Scratch::new().await;
  let served = served(&scratch).await;
  let context = Arc::clone(&served.context);
  let db = &context.db;
  let mut left = Vec::new();

  for (language, expected) in [
    (None, "no language was recorded"),
    (Some("xx"), "the language xx it was taken in with is none the spoken words know"),
  ] {
    let Taken::New(id) = store::syntheses::insert(db, &left_line("voice-b", "Left.", "ko"))
      .await
      .expect("the store answers")
    else {
      panic!("a new synthesis is taken in");
    };

    db.execute_unprepared(&match language {
      Some(language) => {
        format!(r#"UPDATE "voice_syntheses" SET "language" = '{language}' WHERE "id" = {id}"#)
      }
      None => format!(r#"UPDATE "voice_syntheses" SET "language" = NULL WHERE "id" = {id}"#),
    })
    .await
    .expect("the language is changed");
    left.push((id, expected));
  }

  let taken = bmo_voice::http::take_up(Arc::clone(&context), served.events.clone())
    .await
    .expect("the left lines are read");

  assert_eq!(taken, 0, "a line with no language to speak in is not spoken");

  for (id, expected) in left {
    let row = store::syntheses::get(db, id)
      .await
      .expect("the store answers")
      .expect("the line stands");

    assert_eq!(row.state, bmo_voice::wire::SynthesisState::Failed, "synthesis {id}");
    assert!(row.failure.as_deref().is_some_and(|why| why.contains(expected)), "{:?}", row.failure);
  }
}
