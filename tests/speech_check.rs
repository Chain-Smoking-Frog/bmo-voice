//! `bmo-voice speech-check` (`docs/boundary-api.md`, 「The speech check」): each line's first sound and whole time
//! are held to the policy's targets, a line read or converted on the processor to its first sound alone, and a line that
//! does not end done is past its target.

use std::sync::Arc;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use bmo_voice::client::VoiceClient;
use bmo_voice::policy::POLICY;
use bmo_voice::speech_check::{Measured, lines, run};
use bmo_voice::wire::SynthesisState;
use serde_json::{Value, json};

// What the stand-in engine answers for each line, by the first sound's wait, the sound's length and the device.
#[derive(Clone)]
struct Answer {
  first_ms: i64,
  sound_ms: i64,
  read_device: &'static str,
  device: &'static str,
  state: &'static str,
}

async fn synthesis(State(answer): State<Arc<Answer>>, Json(asked): Json<Value>) -> Json<Value> {
  Json(json!({
    "id": 7,
    "voiceName": asked["voiceName"],
    "text": asked["text"],
    "spoken": null,
    "emotion": null,
    "state": answer.state,
    "failure": (answer.state == "failed").then_some("the speech API did not answer"),
    "durationMs": answer.sound_ms,
    "soundAt": 10_000 + answer.first_ms,
    "timings": { "readDevice": answer.read_device, "device": answer.device },
    "createdAt": 10_000,
  }))
}

async fn checked(answer: Answer) -> bmo_voice::speech_check::Report {
  let router = Router::new().route("/syntheses", post(synthesis)).with_state(Arc::new(answer));
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
  let at = listener.local_addr().expect("its address");

  tokio::spawn(async move { axum::serve(listener, router).await });

  let client = VoiceClient::new(&format!("http://{at}/"), None).expect("a client");

  run(&client, "tester", &lines()).await.expect("the check ran")
}

#[tokio::test]
async fn lines_within_their_targets_pass_and_name_each_stage() {
  let report = checked(Answer {
    first_ms: 600,
    sound_ms: 1_000_000,
    read_device: "card",
    device: "card",
    state: "done",
  })
  .await;

  assert!(report.within(), "{:?}", report.lines);
  assert_eq!(
    report.lines.iter().map(|line| line.size.as_str()).collect::<Vec<_>>(),
    ["short", "medium", "long"]
  );

  let printed = report.render(&POLICY.speech_check).join("\n");

  assert!(printed.contains("first sound 600 ms (target 1000 ms)"), "{printed}");
  assert!(printed.contains("device card"), "{printed}");
}

#[tokio::test]
async fn a_first_sound_past_its_target_is_over_and_says_which() {
  let report = checked(Answer {
    first_ms: 1_400,
    sound_ms: 1_000_000,
    read_device: "card",
    device: "card",
    state: "done",
  })
  .await;

  assert!(!report.within());
  assert!(report.lines[0].over[0].contains("1400 ms, past 1000 ms"), "{:?}", report.lines[0].over);
  assert!(
    report.lines[1].over.is_empty(),
    "the middle line's 1500 ms stands: {:?}",
    report.lines[1].over
  );
}

#[tokio::test]
async fn a_whole_time_past_the_sounds_share_is_over() {
  let report = checked(Answer {
    first_ms: 600,
    sound_ms: 1,
    read_device: "card",
    device: "card",
    state: "done",
  })
  .await;

  assert!(!report.within());
  assert!(
    report.lines[0].over.iter().any(|over| over.contains("the whole line took")),
    "{:?}",
    report.lines[0].over
  );
}

#[test]
fn a_whole_line_may_take_seven_tenths_of_its_sound() {
  let taking = |total_ms: f64| {
    Measured {
      size: "short".to_owned(),
      synthesis: 7,
      state: SynthesisState::Done,
      failure: None,
      first_sound_ms: Some(500),
      total_ms,
      sound_ms: Some(1_000),
      timings: None,
      over: Vec::new(),
    }
    .judged(&POLICY.speech_check)
    .over
  };

  assert_eq!(taking(600.0), Vec::<String>::new());
  assert_eq!(taking(800.0), ["the whole line took 0.80x its sound, past 0.70x"]);
}

#[tokio::test]
async fn a_line_converted_on_the_processor_is_held_to_its_first_sound_alone() {
  let slow = checked(Answer {
    first_ms: 2_500,
    sound_ms: 1,
    read_device: "processor",
    device: "processor",
    state: "done",
  })
  .await;

  assert!(slow.within(), "{:?}", slow.lines);

  let slower = checked(Answer {
    first_ms: 3_500,
    sound_ms: 1,
    read_device: "processor",
    device: "processor",
    state: "done",
  })
  .await;

  assert!(!slower.within());
}

#[tokio::test]
async fn a_line_read_on_the_processor_is_held_to_the_processors_target_too() {
  let report = checked(Answer {
    first_ms: 2_500,
    sound_ms: 1,
    read_device: "processor",
    device: "card",
    state: "done",
  })
  .await;

  assert!(report.within(), "{:?}", report.lines);

  let printed = report.render(&POLICY.speech_check).join("\n");

  assert!(printed.contains("(target 3000 ms)"), "{printed}");
  assert!(printed.contains("read on processor · device card"), "{printed}");
}

#[tokio::test]
async fn a_line_that_does_not_end_done_is_over_with_its_reason() {
  let report = checked(Answer {
    first_ms: 600,
    sound_ms: 1_000,
    read_device: "card",
    device: "card",
    state: "failed",
  })
  .await;

  assert!(!report.within());
  assert!(
    report.lines[0].over[0].contains("ended failed: the speech API did not answer"),
    "{:?}",
    report.lines[0].over
  );
}
