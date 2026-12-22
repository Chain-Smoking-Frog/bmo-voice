//! `bmo-voice speech-check` (`docs/boundary-api.md`, 「The speech check」): a voice made to speak a short, a middle and
//! a long line through the engine's own routes, each stage's time shown beside the policy's target, so a deployment is
//! measured as a listener meets it.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::client::VoiceClient;
use crate::policy::{POLICY, SpeechTargets};
use crate::wire::{NewSynthesis, SoundTimings, SynthesisState};

const SOURCE: &str = include_str!("../data/ko/speech-check.toml");

// How often a line still being made is looked at again.
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// One line to speak and its size.
#[derive(Clone, Debug, Deserialize)]
pub struct Line {
  pub size: String,
  pub text: String,
}

#[derive(Deserialize)]
struct Lines {
  line: Vec<Line>,
}

/// The lines the check speaks, shortest first.
pub fn lines() -> Vec<Line> {
  toml::from_str::<Lines>(SOURCE)
    .unwrap_or_else(|why| panic!("data/ko/speech-check.toml does not read: {why}"))
    .line
}

/// What one line came to.
#[derive(Clone, Debug)]
pub struct Measured {
  pub size: String,
  pub synthesis: i64,
  pub state: SynthesisState,
  pub failure: Option<String>,
  /// From the synthesis being taken in to its first sound, in milliseconds.
  pub first_sound_ms: Option<i64>,
  /// From the check asking to the sound being whole, in milliseconds.
  pub total_ms: f64,
  /// How long the sound runs, in milliseconds.
  pub sound_ms: Option<i64>,
  pub timings: Option<SoundTimings>,
  /// What went past its target, one sentence each.
  pub over: Vec<String>,
}

impl Measured {
  /// How long the line took to make for each second of its sound.
  pub fn ratio(&self) -> Option<f64> {
    self.sound_ms.filter(|sound| *sound > 0).map(|sound| self.total_ms / sound as f64)
  }

  /// The measure with what of it went past `targets` added to `over`.
  pub fn judged(mut self, targets: &SpeechTargets) -> Self {
    if self.state != SynthesisState::Done {
      let why = self.failure.as_deref().unwrap_or("it gave no reason");

      self
        .over
        .push(format!("synthesis {} ended {}: {why}", self.synthesis, self.state.as_str()));

      return self;
    }

    let timings = self.timings.clone().unwrap_or_default();
    let target = first_target(targets, &self.size, &timings);

    match self.first_sound_ms {
      Some(ms) if ms > target as i64 => {
        self.over.push(format!("the first sound stood after {ms} ms, past {target} ms"));
      }
      Some(_) => {}
      None => self.over.push("the synthesis tells no first sound".to_owned()),
    }

    // A line made on the processor is held to its first sound alone: it is made no faster than it is said.
    if !on_processor(&timings) {
      match self.ratio() {
        Some(ratio) if ratio > targets.total_ratio => self
          .over
          .push(format!("the whole line took {:.2}x its sound, past {:.2}x", ratio, targets.total_ratio)),
        Some(_) => {}
        None => self.over.push("the synthesis tells no length of its sound".to_owned()),
      }
    }

    self
  }
}

/// Every line's measure.
#[derive(Clone, Debug)]
pub struct Report {
  pub voice: String,
  pub lines: Vec<Measured>,
}

impl Report {
  /// Whether every line was made and stood within its targets.
  pub fn within(&self) -> bool {
    self.lines.iter().all(|line| line.over.is_empty())
  }

  /// The report as the lines the command prints, each stage beside its target.
  pub fn render(&self, targets: &SpeechTargets) -> Vec<String> {
    let mut printed = vec![format!("speech check of {}", self.voice)];

    for line in &self.lines {
      let said = |value: Option<i64>| value.map_or_else(|| "-".to_owned(), |ms| format!("{ms} ms"));
      let timings = line.timings.clone().unwrap_or_default();
      let target = line.first_sound_ms.map(|_| first_target(targets, &line.size, &timings));

      printed.push(format!(
        "{}: {} · first sound {} (target {}) · whole {:.0} ms · sound {} · {} of the sound (target {}) · read on {} · device {} · node {}",
        line.size,
        line.state.as_str(),
        said(line.first_sound_ms),
        target.map_or_else(|| "-".to_owned(), |ms| format!("{ms} ms")),
        line.total_ms,
        said(line.sound_ms),
        line.ratio().map_or_else(|| "-".to_owned(), |ratio| format!("{ratio:.2}x")),
        format_args!("{:.2}x", targets.total_ratio),
        timings.read_device.as_deref().unwrap_or("-"),
        timings.device.as_deref().unwrap_or("-"),
        timings.node.as_deref().unwrap_or("-"),
      ));
      printed.push(format!(
        "  card wait {} · node {} · queue {} · read {} · convert {} · server first {} · engine asked {}",
        said(timings.card_wait_ms),
        said(timings.node_ms),
        said(timings.queue_ms),
        said(timings.read_ms),
        said(timings.convert_ms),
        said(timings.first_ms),
        said(timings.asked_ms),
      ));

      for over in &line.over {
        printed.push(format!("  over: {over}"));
      }
    }

    printed
  }
}

// Whether the line's first piece was read or converted on the processor.
fn on_processor(timings: &SoundTimings) -> bool {
  [&timings.read_device, &timings.device]
    .iter()
    .any(|device| device.as_deref() == Some("processor"))
}

// The first sound's target of a line: the processor's where its first piece was made there, its size's otherwise.
fn first_target(targets: &SpeechTargets, size: &str, timings: &SoundTimings) -> u64 {
  if on_processor(timings) {
    return targets.processor_first_sound_ms;
  }

  targets.first_sound_ms.get(size).copied().unwrap_or(targets.processor_first_sound_ms)
}

/// `lines` spoken in `voice` one after the other and each held to the policy's targets.
pub async fn run(client: &VoiceClient, voice: &str, lines: &[Line]) -> Result<Report, String> {
  let targets = &POLICY.speech_check;
  let mut measured = Vec::new();

  for line in lines {
    measured.push(measure(client, voice, line, targets).await?);
  }

  Ok(Report {
    voice: voice.to_owned(),
    lines: measured,
  })
}

async fn measure(
  client: &VoiceClient,
  voice: &str,
  line: &Line,
  targets: &SpeechTargets,
) -> Result<Measured, String> {
  let began = Instant::now();
  let mut held = client
    .create_synthesis(&NewSynthesis {
      voice_name: voice.to_owned(),
      text: line.text.clone(),
      spoken: None,
      language: None,
      emotion: None,
      style: None,
      seed: None,
      key: None,
      asked_by: None,
    })
    .await
    .map_err(|why| why.to_string())?;
  let id = held.id;

  while matches!(held.state, SynthesisState::Waiting | SynthesisState::Speaking) {
    tokio::time::sleep(LOOK_AGAIN).await;
    held = client.synthesis(id).await.map_err(|why| why.to_string())?;
  }

  let total_ms = began.elapsed().as_secs_f64() * 1_000.0;
  let first_sound_ms = held.sound_at.map(|at| at - held.created_at);
  let measured = Measured {
    size: line.size.clone(),
    synthesis: id,
    state: held.state,
    failure: held.failure.clone(),
    first_sound_ms,
    total_ms,
    sound_ms: held.duration_ms,
    timings: held.timings.clone(),
    over: Vec::new(),
  };

  Ok(measured.judged(targets))
}
