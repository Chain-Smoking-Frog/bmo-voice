//! What sounds in a live talk that is no speech (`docs/boundary-api.md`, 「Spoken talk」). The sound tagger hears, a
//! second at a time, what of the latest sound nobody speaks in, and a class it goes on hearing is told once. Every
//! place is a sample number of the sound heard. This is the state alone: the caller asks the model.

use std::collections::{BTreeMap, VecDeque};
use std::sync::LazyLock;

use serde::Deserialize;

use crate::policy::LivePolicy;
use crate::speech::live_models::{CLASSES, FRAME_SAMPLES};
use crate::speech::tracker::Heard;
use crate::speech::turn::SAMPLE_RATE;
use crate::wire::HeardSound;

const PER_MS: u64 = SAMPLE_RATE as u64 / 1_000;
const FRAME_MS: u64 = FRAME_SAMPLES as u64 / PER_MS;

const SOURCE: &str = include_str!("../../policy/sounds.toml");

/// One AudioSet class: its place among the model's answers, its English name, and the code a screen words it by,
/// empty for a class that is never told.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Class {
  pub index: usize,
  pub name: String,
  pub code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
  sounds: Vec<Class>,
}

/// The classes in the model's order (`policy/sounds.toml`).
pub static TABLE: LazyLock<Vec<Class>> = LazyLock::new(|| {
  let table: Table = toml::from_str(SOURCE).unwrap_or_else(|why| panic!("policy/sounds.toml: {why}"));
  let in_order = table.sounds.iter().enumerate().all(|(at, class)| class.index == at);

  assert!(
    table.sounds.len() == CLASSES && in_order,
    "policy/sounds.toml lists each class in its place"
  );
  table.sounds
});

/// The sound to ask the tagger about.
#[derive(Debug)]
pub struct Window {
  pub samples: Vec<f32>,
}

/// Sounds to tell, the likeliest first, and where they began and were last heard.
#[derive(Debug)]
pub struct Told {
  pub from: u64,
  pub to: u64,
  pub sounds: Vec<HeardSound>,
}

// A class being heard: where its sound began, where it was first and last heard, its best score, and whether it was
// told.
#[derive(Clone, Copy, Debug)]
struct Span {
  from: u64,
  began: u64,
  last: u64,
  score: f32,
  told: bool,
}

#[derive(Debug)]
pub struct Sounds {
  policy: LivePolicy,
  /// The frames of the latest window, and whether anyone speaks in each.
  frames: VecDeque<([i16; FRAME_SAMPLES], bool)>,
  end: u64,
  asked_at: u64,
  /// Where the window now asked about begins and ends.
  asked: Option<(u64, u64)>,
  spans: BTreeMap<usize, Span>,
}

impl Sounds {
  pub fn new(policy: LivePolicy) -> Self {
    Self {
      policy,
      frames: VecDeque::new(),
      end: 0,
      asked_at: 0,
      asked: None,
      spans: BTreeMap::new(),
    }
  }

  /// More of the sound, whole frames of it, with who spoke in them and again in those just before.
  pub fn hear(&mut self, sound: &[i16], heard: &Heard) {
    let kept = self.frames.len();
    let (fresh, _) = sound.as_chunks::<FRAME_SAMPLES>();

    self.frames.extend(fresh.iter().map(|frame| (*frame, false)));
    self.end += (fresh.len() * FRAME_SAMPLES) as u64;

    for (at, voices) in heard.frames.iter().enumerate() {
      if let Some(frame) = (kept + at).checked_sub(heard.before).and_then(|at| self.frames.get_mut(at)) {
        frame.1 = !voices.is_empty();
      }
    }

    let most = (self.policy.sound_window_ms / FRAME_MS) as usize;

    while self.frames.len() > most {
      self.frames.pop_front();
    }
  }

  /// The sound to ask about now: once a `sound_every_ms`, the frames of the window nobody speaks in, where they run
  /// `sound_least_ms`; none while an asking is out.
  pub fn window(&mut self) -> Option<Window> {
    if self.asked.is_some() || self.end < self.asked_at + self.policy.sound_every_ms * PER_MS {
      return None;
    }

    self.asked_at = self.end;

    let first = self.frames.iter().position(|(_, voiced)| !voiced)?;
    let samples: Vec<f32> = self
      .frames
      .iter()
      .filter(|(_, voiced)| !voiced)
      .flat_map(|(frame, _)| frame)
      .map(|&sample| f32::from(sample) / 32_768.0)
      .collect();

    if (samples.len() as u64) < self.policy.sound_least_ms * PER_MS {
      return None;
    }

    let start = self.end - (self.frames.len() * FRAME_SAMPLES) as u64;

    self.asked = Some((start + (first * FRAME_SAMPLES) as u64, self.end));

    Some(Window { samples })
  }

  /// The tagger's probability of each class in the window asked about.
  pub fn answered(&mut self, probabilities: &[f32]) {
    let Some((from, to)) = self.asked.take() else {
      return;
    };

    for (class, &score) in TABLE.iter().zip(probabilities) {
      if class.code.is_empty() {
        continue;
      }

      match self.spans.get_mut(&class.index) {
        Some(span) if score >= self.policy.sound_ends => {
          span.last = to;
          span.score = span.score.max(score);
        }
        Some(_) => {}
        None if score >= self.policy.sound_starts => {
          let span = Span {
            from,
            began: to,
            last: to,
            score,
            told: false,
          };

          self.spans.insert(class.index, span);
        }
        None => {}
      }
    }
  }

  /// The asking gave nothing.
  pub fn unanswered(&mut self) {
    self.asked = None;
  }

  /// What is to be told now: once a class has been gone `sound_ends_after_ms` or heard `sound_told_after_ms`, every
  /// class not yet told, the `sounds_most` likeliest of them named. A told class is told again only after it has been
  /// gone `sound_again_after_seconds`.
  pub fn told(&mut self) -> Option<Told> {
    let (end, policy) = (self.end, self.policy);
    let again = policy.sound_again_after_seconds * 1_000 * PER_MS;
    let due = self.spans.values().any(|span| {
      !span.told
        && (end - span.last >= policy.sound_ends_after_ms * PER_MS
          || span.last - span.began >= policy.sound_told_after_ms * PER_MS)
    });
    let told = due.then(|| {
      let mut waiting: Vec<(usize, Span)> = self
        .spans
        .iter()
        .filter(|(_, span)| !span.told)
        .map(|(&index, &span)| (index, span))
        .collect();

      waiting.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
      self.spans.values_mut().for_each(|span| span.told = true);

      Told {
        from: waiting.iter().map(|(_, span)| span.from).min().unwrap_or(end),
        to: waiting.iter().map(|(_, span)| span.last).max().unwrap_or(end),
        sounds: waiting
          .iter()
          .take(policy.sounds_most)
          .map(|&(index, span)| HeardSound {
            name: TABLE[index].name.clone(),
            code: TABLE[index].code.clone(),
            score: span.score,
          })
          .collect(),
      }
    });

    self.spans.retain(|_, span| !span.told || end - span.last < again);
    told
  }

  /// The earliest sample a sound still to be told may begin at.
  pub fn needed_from(&self) -> u64 {
    let window = self.end.saturating_sub(self.policy.sound_window_ms * PER_MS);
    let waiting = self.spans.values().filter(|span| !span.told).map(|span| span.from);
    let asked = self.asked.map(|(from, _)| from);

    waiting.chain(asked).fold(window, u64::min)
  }
}
