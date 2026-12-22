//! The parts a live talk's sound falls into (`docs/boundary-api.md`, 「Spoken talk」): the sound of the part being
//! said, the pause it stands in, and where it is cut from the next. Every place is a sample number of the sound sent,
//! so no sound is left out of a part or put in two.

use crate::policy::TalkPolicy;
use crate::speech::turn::SAMPLE_RATE;

const PER_MS: u64 = SAMPLE_RATE as u64 / 1_000;

/// The most samples one part holds, five minutes, within what a hearing takes.
const MOST: u64 = 300 * SAMPLE_RATE as u64;

/// A pause the speaker is in.
#[derive(Clone, Copy, Debug)]
struct Pause {
  number: u64,
  /// Where the sound stood when the pause was told.
  told: u64,
  /// Where the last judged sound of it ended.
  judged_to: Option<u64>,
  /// Whether it was last judged not to have ended the turn.
  unfinished: bool,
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
}

/// The part being said.
#[derive(Debug)]
pub struct Parts {
  policy: TalkPolicy,
  silence_ms: u64,
  patience_ms: u64,
  from: u64,
  samples: Vec<i16>,
  /// Whether nothing was said in it yet: the part before ended in a pause that goes on.
  quiet: bool,
  pause: Option<Pause>,
  pauses: u64,
}

impl Parts {
  /// The parts of a talk whose first pause is told after `silence_ms` of silence and whose part ends once a pause
  /// lasts `patience_ms`.
  pub fn new(policy: TalkPolicy, silence_ms: u64, patience_ms: u64) -> Self {
    Self {
      policy,
      silence_ms,
      patience_ms,
      from: 0,
      samples: Vec::new(),
      quiet: false,
      pause: None,
      pauses: 0,
    }
  }

  pub fn from(&self) -> u64 {
    self.from
  }

  pub fn end(&self) -> u64 {
    self.from + self.samples.len() as u64
  }

  pub fn samples(&self) -> &[i16] {
    &self.samples
  }

  /// Whether words are being said: the part holds speech and no pause stands.
  pub fn speaking(&self) -> bool {
    !self.quiet && self.pause.is_none()
  }

  /// The number of the pause standing.
  pub fn pause(&self) -> Option<u64> {
    self.pause.map(|pause| pause.number)
  }

  /// More of the sound, and the part it ended where one did.
  pub fn hear(&mut self, sound: impl IntoIterator<Item = i16>) -> Option<Cut> {
    self.samples.extend(sound);

    if self.quiet && self.samples.len() as u64 > MOST {
      let left = self.samples.len() - SAMPLE_RATE as usize;

      self.samples.drain(..left);
      self.from += left as u64;
    }

    if !self.quiet && self.samples.len() as u64 >= MOST {
      return Some(self.cut(self.end(), true));
    }

    self.outlasted()
  }

  /// The speaker fell silent `silence_ms` ago. Answers whether a pause now stands that did not.
  pub fn paused(&mut self) -> bool {
    if self.quiet || self.pause.is_some() || self.samples.is_empty() {
      return false;
    }

    self.pauses += 1;
    self.pause = Some(Pause {
      number: self.pauses,
      told: self.end(),
      judged_to: None,
      unfinished: false,
    });

    true
  }

  /// The speaker speaks again. Answers whether this begins the speech of the part.
  pub fn resumed(&mut self) -> bool {
    self.pause = None;

    std::mem::take(&mut self.quiet)
  }

  /// The part a pause that reached the patience ends.
  pub fn outlasted(&mut self) -> Option<Cut> {
    let pause = self.pause?;

    (self.lasted(pause.told, self.end()) >= self.patience_ms)
      .then(|| self.cut(self.middle(pause), pause.unfinished))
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

  /// The part a judgement of the pause `number`, made of the sound up to `to`, ends. A pause that is over is judged by
  /// no one.
  pub fn judged(&mut self, number: u64, to: u64, probability: f32) -> Option<Cut> {
    let pause = self.pause.filter(|pause| pause.number == number)?;
    let needed = if self.lasted(pause.told, to) < self.policy.early_pause_ms {
      self.policy.early_probability
    } else {
      self.policy.probability
    };

    let ended = probability >= needed;

    if let Some(standing) = &mut self.pause {
      standing.unfinished = !ended;
    }

    ended.then(|| self.cut(self.middle(pause), false))
  }

  // How long the pause told at `told` has lasted once the sound stands at `to`.
  fn lasted(&self, told: u64, to: u64) -> u64 {
    self.silence_ms + to.saturating_sub(told) / PER_MS
  }

  // The middle of a pause, where no word is.
  fn middle(&self, pause: Pause) -> u64 {
    let began = pause.told.saturating_sub(self.silence_ms * PER_MS).max(self.from);

    began + (self.end() - began) / 2
  }

  fn cut(&mut self, at: u64, unfinished: bool) -> Cut {
    let rest = self.samples.split_off((at - self.from) as usize);
    let samples = std::mem::replace(&mut self.samples, rest);
    let from = std::mem::replace(&mut self.from, at);

    // A part cut at its length goes on being said.
    self.quiet = self.pause.take().is_some();

    Cut {
      from,
      to: at,
      samples,
      unfinished,
    }
  }
}
