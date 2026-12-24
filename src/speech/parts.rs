//! The parts a live talk's sound falls into (`docs/boundary-api.md`, 「Spoken talk」): the sound of the part being
//! said, whose it is, the pause it stands in, and where it is cut from the next. A voice opens a part and its pause
//! ends it, whatever else sounds. Every place is a sample number of the sound heard, on a frame's edge.

use std::collections::HashMap;

use crate::policy::TalkPolicy;
use crate::speech::live_models::FRAME_SAMPLES;
use crate::speech::tracker::Heard;
use crate::speech::turn::SAMPLE_RATE;

const PER_MS: u64 = SAMPLE_RATE as u64 / 1_000;
const FRAME: u64 = FRAME_SAMPLES as u64;

/// The most samples one part holds, five minutes, within what a hearing takes.
const MOST: u64 = 300 * SAMPLE_RATE as u64;
/// The frames a voice speaks before it opens a part.
const OPENS: usize = 30;
/// The frames a voice speaks after the part's own fell silent before the part is its.
const TAKES_OVER: usize = 40;
/// The sound a part has before its voice's first frame.
const LEAD: u64 = 300 * PER_MS;
/// The latest sound kept while no part is open.
const KEPT: u64 = SAMPLE_RATE as u64;

/// A pause the part's voice is in.
#[derive(Clone, Copy, Debug)]
struct Pause {
  number: u64,
  /// Where the voice had stopped when the pause was told.
  from: u64,
  /// Where the last judged sound of it ended.
  judged_to: Option<u64>,
  /// Whether it was last judged not to have ended the turn.
  unfinished: bool,
}

/// Whose the open part is, and where that voice began and last spoke in it.
#[derive(Clone, Copy, Debug)]
struct Open {
  owner: u32,
  began: u64,
  ended: u64,
}

/// Why and where a part ends.
#[derive(Debug)]
pub struct Cut {
  pub from: u64,
  pub to: u64,
  /// The part's sound.
  pub samples: Vec<i16>,
  /// Whether it did not sound finished: judged so at its pause, or cut at its length.
  pub unfinished: bool,
  /// The pause it ends in, where one stood.
  pub pause: Option<u64>,
  /// Whether another voice spoke after its own fell silent, so that sound heard past its end holds other words.
  pub mixed: bool,
  /// The number of the voice it is.
  pub owner: u32,
  /// The frames of its sound in which that voice speaks.
  pub spoken: Vec<i16>,
  /// How many parts that voice had opened.
  pub opening: u64,
  /// Where that voice began and ended speaking in it.
  pub began: u64,
  pub ended: u64,
}

/// The sound kept of a talk and the part open in it.
#[derive(Debug)]
pub struct Parts {
  policy: TalkPolicy,
  silence: u64,
  patience_ms: u64,
  from: u64,
  samples: Vec<i16>,
  /// The voices of each frame of `samples`.
  voices: Vec<Vec<u32>>,
  open: Option<Open>,
  pause: Option<Pause>,
  pauses: u64,
  openings: HashMap<u32, u64>,
  hushed: bool,
}

impl Parts {
  /// The parts of a talk whose pause is told once a part's voice is silent `silence_ms`, and whose part ends once the
  /// pause lasts `patience_ms`.
  pub fn new(policy: TalkPolicy, silence_ms: u64, patience_ms: u64) -> Self {
    Self {
      policy,
      silence: silence_ms * PER_MS,
      patience_ms,
      from: 0,
      samples: Vec::new(),
      voices: Vec::new(),
      open: None,
      pause: None,
      pauses: 0,
      openings: HashMap::new(),
      hushed: true,
    }
  }

  /// Where the kept sound begins: everything before it is in a part already cut, or in none.
  pub fn from(&self) -> u64 {
    self.from
  }

  pub fn end(&self) -> u64 {
    self.from + self.samples.len() as u64
  }

  pub fn samples(&self) -> &[i16] {
    &self.samples
  }

  /// Whether a part is open.
  pub fn open(&self) -> bool {
    self.open.is_some()
  }

  /// The number of the voice the open part is.
  pub fn owner(&self) -> Option<u32> {
    self.open.map(|open| open.owner)
  }

  /// The frames of the kept sound before `at` in which `voice` speaks.
  pub fn spoken(&self, voice: u32, at: u64) -> Vec<i16> {
    let frames = (at.saturating_sub(self.from) / FRAME) as usize;

    self
      .samples
      .as_chunks::<FRAME_SAMPLES>()
      .0
      .iter()
      .zip(&self.voices)
      .take(frames)
      .filter(|(_, voices)| voices.contains(&voice))
      .flat_map(|(sound, _)| *sound)
      .collect()
  }

  /// Whether words are being said: a part is open and no pause stands.
  pub fn speaking(&self) -> bool {
    self.open.is_some() && self.pause.is_none()
  }

  /// Whether nobody spoke in the latest sound heard.
  pub fn hushed(&self) -> bool {
    self.hushed
  }

  /// The number of the pause standing.
  pub fn pause(&self) -> Option<u64> {
    self.pause.map(|pause| pause.number)
  }

  /// How many parts the voice `owner` has opened.
  pub fn openings(&self, owner: u32) -> u64 {
    self.openings.get(&owner).copied().unwrap_or_default()
  }

  /// More of the sound, whole frames of it, with who spoke in them and again in those just before; and the parts it
  /// ended.
  pub fn hear(&mut self, sound: &[i16], heard: &Heard) -> Vec<Cut> {
    let kept = self.voices.len();

    self.samples.extend_from_slice(sound);
    self.voices.resize(self.samples.len() / FRAME_SAMPLES, Vec::new());

    for (at, voices) in heard.frames.iter().enumerate() {
      // A frame judged again may lie before what is kept.
      if let Some(frame) = (kept + at).checked_sub(heard.before).and_then(|at| self.voices.get_mut(at)) {
        frame.clone_from(voices);
      }
    }

    self.hushed = heard.frames.iter().skip(heard.before).all(Vec::is_empty);

    self.settled()
  }

  /// Where the sound to judge ends, where a judging of the pause is due.
  pub fn due(&mut self) -> Option<(u64, u64)> {
    let end = self.end();
    let again = self.policy.judge_again_ms * PER_MS;
    let pause = self.pause.as_mut()?;

    if pause.judged_to.is_some_and(|judged| end < judged + again) {
      return None;
    }

    pause.judged_to = Some(end);

    Some((pause.number, end))
  }

  /// The parts a judgement of the pause `number`, made of the sound up to `to`, ends. A pause that is over is judged
  /// by no one.
  pub fn judged(&mut self, number: u64, to: u64, probability: f32) -> Vec<Cut> {
    let Some(pause) = self.pause.filter(|pause| pause.number == number) else {
      return Vec::new();
    };
    let needed = if lasted(pause, to) < self.policy.early_pause_ms {
      self.policy.early_probability
    } else {
      self.policy.probability
    };

    if probability < needed {
      if let Some(standing) = &mut self.pause {
        standing.unfinished = true;
      }

      return Vec::new();
    }

    let mut cuts: Vec<Cut> = self.close(self.middle(pause), false).into_iter().collect();

    cuts.extend(self.settled());
    cuts
  }

  // Opens, pauses and cuts until what is kept asks for nothing more.
  fn settled(&mut self) -> Vec<Cut> {
    let mut cuts = Vec::new();

    loop {
      let Some(mut open) = self.open else {
        match self.first_to_speak(0, OPENS, None) {
          Some((owner, first)) => {
            self.drop_to(first.saturating_sub(LEAD));
            self.begin(owner, first);
            continue;
          }
          None => {
            self.drop_to(self.end().saturating_sub(KEPT));
            return cuts;
          }
        }
      };

      if let Some(at) = self.voices.iter().rposition(|voices| voices.contains(&open.owner)) {
        open.ended = self.from + (at as u64 + 1) * FRAME;
        self.open = Some(open);
      }

      if self.pause.is_some_and(|pause| open.ended > pause.from) {
        self.pause = None;
      }

      let silent = self.end().saturating_sub(open.ended);
      let paused = silent > 0 && silent >= self.silence;

      if paused && let Some((next, first)) = self.first_to_speak(open.ended, TAKES_OVER, Some(open.owner)) {
        let at = open.ended.max(first.saturating_sub(LEAD));

        cuts.extend(self.close(at, false));
        self.begin(next, first);
        continue;
      }

      if self.samples.len() as u64 >= MOST {
        cuts.extend(self.close(self.end(), true));
        // Its voice goes on, in a part of its own.
        self.begin(open.owner, self.from);
        continue;
      }

      if paused && self.pause.is_none() {
        self.pauses += 1;
        self.pause = Some(Pause {
          number: self.pauses,
          from: open.ended,
          judged_to: None,
          unfinished: false,
        });
      }

      match self.pause.filter(|pause| lasted(*pause, self.end()) >= self.patience_ms) {
        Some(pause) => cuts.extend(self.close(self.middle(pause), pause.unfinished)),
        None => return cuts,
      }
    }
  }

  fn begin(&mut self, owner: u32, first: u64) {
    self.open = Some(Open {
      owner,
      began: first,
      ended: first,
    });
    *self.openings.entry(owner).or_default() += 1;
  }

  // The voice other than `not` that speaks `least` frames of what is kept from `after` on, the first to begin where
  // several do, and where it begins.
  fn first_to_speak(&self, after: u64, least: usize, not: Option<u32>) -> Option<(u32, u64)> {
    let skipped = (after.saturating_sub(self.from) / FRAME) as usize;
    let mut heard: HashMap<u32, (usize, usize)> = HashMap::new();

    for (at, voices) in self.voices.iter().enumerate().skip(skipped) {
      for &voice in voices.iter().filter(|&&voice| Some(voice) != not) {
        heard.entry(voice).or_insert((at, 0)).1 += 1;
      }
    }

    heard
      .into_iter()
      .filter(|(_, (_, count))| *count >= least)
      .min_by_key(|&(voice, (first, _))| (first, voice))
      .map(|(voice, (first, _))| (voice, self.from + first as u64 * FRAME))
  }

  // The middle of a pause, where no word is, and no later than another voice's first word in it.
  fn middle(&self, pause: Pause) -> u64 {
    let began = pause.from.max(self.from);
    let middle = began + (self.end() - began) / 2;
    let owner = self.open.map(|open| open.owner);
    let other = self.first_to_speak(began, 1, owner).map_or(middle, |(_, first)| first);

    middle.min(other) / FRAME * FRAME
  }

  // Ends the open part at `at`; none where that leaves it no sound.
  fn close(&mut self, at: u64, unfinished: bool) -> Option<Cut> {
    let open = self.open.take()?;
    let pause = self.pause.take().map(|pause| pause.number);

    if at <= self.from {
      return None;
    }

    let spoken = (open.ended.saturating_sub(self.from) / FRAME) as usize;
    let mixed = self
      .voices
      .iter()
      .skip(spoken)
      .any(|voices| voices.iter().any(|&voice| voice != open.owner));
    let from = self.from;
    let own = self.spoken(open.owner, at);
    let samples = self.drop_to(at);

    Some(Cut {
      from,
      to: at,
      samples,
      unfinished,
      pause,
      mixed,
      owner: open.owner,
      spoken: own,
      opening: self.openings(open.owner),
      began: open.began,
      ended: open.ended,
    })
  }

  // The kept sound before `at`, taken out of what is kept.
  fn drop_to(&mut self, at: u64) -> Vec<i16> {
    let frames = (at.saturating_sub(self.from) / FRAME) as usize;
    let rest = self.samples.split_off(frames * FRAME_SAMPLES);

    self.voices.drain(..frames);
    self.from += (frames * FRAME_SAMPLES) as u64;

    std::mem::replace(&mut self.samples, rest)
  }
}

// How long the pause has lasted once the sound stands at `to`, in milliseconds.
fn lasted(pause: Pause, to: u64) -> u64 {
  to.saturating_sub(pause.from) / PER_MS
}
