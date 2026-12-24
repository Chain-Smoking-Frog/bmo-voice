//! What keeps each voice of a live talk one voice (`docs/boundary-api.md`, 「The policy」). The diarizer tells voices
//! apart within one sound alone, so it hears every new step behind a memory of the talk's speech, and each of its
//! channels is the voice the memory already holds in the same frames. The memory is of speech, not of time: the latest
//! speech, each voice's latest speech however old, and the sound just heard as it came. It is held in memory only.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::live_models::{FRAME_SAMPLES, VOICES};
use crate::policy::POLICY;

const FRAME_MS: u64 = 10;
const FRAMES_A_SECOND: usize = 1_000 / FRAME_MS as usize;
/// The sound kept on either side of speech, in frames.
const AROUND: u64 = 15;
/// The least a channel speaks to be anyone.
const LEAST: usize = 20;
/// The frames a channel shares with a voice's memory to be that voice.
const SHARED: usize = 20;
/// The least a channel speaks to begin a voice, and a voice's memory holds to be compared by print.
const LEAST_VOICE: usize = 30;
/// The score of two prints at which a channel no memory places is a voice already heard.
const SAME_PRINT: f32 = 0.5;
/// The frames before the new ones that the latest hearing judges again.
const AGAIN: usize = FRAMES_A_SECOND;

/// What a talk's memory is held to.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
  /// The most frames of the latest speech heard again.
  pub memory: usize,
  /// The frames of each voice's latest speech heard again however old.
  pub voice_memory: usize,
  /// The frames just heard that are heard again as they came.
  pub tail: usize,
  /// How long a talk nobody spoke in is kept.
  pub forget: Duration,
}

impl Rules {
  /// The policy's values (`policy/voice.toml`).
  pub fn policy() -> Self {
    let live = &POLICY.live;

    Self {
      memory: live.memory_seconds as usize * FRAMES_A_SECOND,
      voice_memory: live.voice_memory_seconds as usize * FRAMES_A_SECOND,
      tail: (live.tail_ms / FRAME_MS) as usize,
      forget: Duration::from_secs(POLICY.speakers.talk_forget_minutes * 60),
    }
  }
}

/// Who spoke in the frames a hearing judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
  /// The tracker that numbered the voices; another one numbers them afresh.
  pub tracker: u64,
  /// How many of the frames come before the new sound, judged again.
  pub before: usize,
  /// The numbers of the voices speaking in each frame, those judged again first and then the new ones.
  pub frames: Vec<Vec<u32>>,
  /// Whether each of those frames holds speech no number is given to.
  pub unnumbered: Vec<bool>,
}

// Ten milliseconds of a talk and who speaks in them.
#[derive(Clone, Debug)]
struct Frame {
  at: u64,
  samples: [i16; FRAME_SAMPLES],
  voices: Vec<u32>,
}

/// One talk's memory and the voices numbered in it, from 1, a number never given to another.
#[derive(Debug)]
pub struct Tracker {
  id: u64,
  rules: Rules,
  /// The kept frames before the tail, in the talk's order.
  memory: Vec<Frame>,
  tail: VecDeque<Frame>,
  heard: u64,
  voices: u32,
  spoke: Instant,
}

impl Tracker {
  pub fn new(rules: Rules, now: Instant) -> Self {
    static MADE: AtomicU64 = AtomicU64::new(1);

    Self {
      id: MADE.fetch_add(1, Ordering::Relaxed),
      rules,
      memory: Vec::new(),
      tail: VecDeque::new(),
      heard: 0,
      voices: 0,
      spoke: now,
    }
  }

  /// Takes in `fresh`, the next whole frames of the talk: `voices` is the diarizer and `print` the unit embedding of
  /// a sound. Where either fails the tracker stays as it was.
  pub async fn hear<V, P>(
    &mut self,
    fresh: &[i16],
    now: Instant,
    voices: impl FnOnce(Vec<f32>) -> V,
    mut print: impl FnMut(Vec<f32>) -> P,
  ) -> Result<Heard, String>
  where
    V: Future<Output = Result<Vec<[bool; VOICES]>, String>>,
    P: Future<Output = Result<Vec<f32>, String>>,
  {
    let (fresh, rest) = fresh.as_chunks::<FRAME_SAMPLES>();

    debug_assert!(rest.is_empty(), "a hearing takes whole frames");

    let kept = self.memory.len() + self.tail.len();
    let sounds: Vec<&[i16; FRAME_SAMPLES]> = self.kept().map(|frame| &frame.samples).chain(fresh).collect();
    let active = voices(sound_of(sounds.iter().copied())).await?;

    if active.len() != sounds.len() {
      return Err(format!("the diarizer answered {} frames of {}", active.len(), sounds.len()));
    }

    let speaks = |channel: usize| active.iter().filter(|frame| frame[channel]).count();
    let mut channels: Vec<usize> = (0..VOICES).collect();

    channels.sort_by_key(|&channel| std::cmp::Reverse(speaks(channel)));

    let mut made = self.voices;
    let mut taken: Vec<(usize, u32)> = Vec::new();

    for channel in channels {
      if speaks(channel) < LEAST {
        continue;
      }

      let free = |voice: &u32| taken.iter().all(|(_, held)| held != voice);
      let voice = match self.sharing(&active[..kept], channel, free) {
        Some(voice) => voice,
        None if active[kept..].iter().all(|frame| !frame[channel]) => continue,
        None => {
          let spoken =
            sounds.iter().zip(&active).filter(|(_, frame)| frame[channel]).map(|(sound, _)| *sound);
          let own = print(sound_of(spoken)).await?;
          let mut nearest: Option<(f32, u32)> = None;

          for voice in (1..=self.voices).filter(free) {
            let held: Vec<_> = self.kept().filter(|frame| frame.voices.contains(&voice)).collect();

            if held.len() < LEAST_VOICE {
              continue;
            }

            let other = print(sound_of(held.iter().map(|frame| &frame.samples))).await?;
            let score = own.iter().zip(&other).map(|(a, b)| a * b).sum::<f32>();

            if score >= SAME_PRINT && nearest.is_none_or(|(best, _)| score > best) {
              nearest = Some((score, voice));
            }
          }

          match nearest {
            Some((_, voice)) => voice,
            None if speaks(channel) >= LEAST_VOICE => {
              made += 1;
              made
            }
            None => continue,
          }
        }
      };

      taken.push((channel, voice));
    }

    self.voices = made;

    Ok(self.written(fresh, &active[kept..], &active[..kept], &taken, now))
  }

  fn kept(&self) -> impl Iterator<Item = &Frame> {
    self.memory.iter().chain(&self.tail)
  }

  // The free voice whose kept frames `channel` speaks in most, where they are enough to be it.
  fn sharing(&self, before: &[[bool; VOICES]], channel: usize, free: impl Fn(&u32) -> bool) -> Option<u32> {
    let mut shared = vec![0_usize; self.voices as usize + 1];

    for (frame, active) in self.kept().zip(before) {
      if active[channel] {
        frame.voices.iter().for_each(|&voice| shared[voice as usize] += 1);
      }
    }

    (1..=self.voices)
      .filter(free)
      .map(|voice| (shared[voice as usize], voice))
      .filter(|(count, _)| *count >= SHARED)
      .max_by_key(|&(count, voice)| (count, std::cmp::Reverse(voice)))
      .map(|(_, voice)| voice)
  }

  // Writes down who spoke, in the new frames and again in the last second before them, and lets go what no later
  // hearing takes.
  fn written(
    &mut self,
    fresh: &[[i16; FRAME_SAMPLES]],
    new: &[[bool; VOICES]],
    before: &[[bool; VOICES]],
    taken: &[(usize, u32)],
    now: Instant,
  ) -> Heard {
    let again = AGAIN.min(self.tail.len());
    let judge = |voices: &mut Vec<u32>, active: &[bool; VOICES]| {
      for &(channel, voice) in taken {
        voices.retain(|&held| held != voice);

        if active[channel] {
          voices.push(voice);
        }
      }

      voices.sort_unstable();
    };
    let mut frames = Vec::with_capacity(again + fresh.len());
    let mut unnumbered = Vec::with_capacity(again + fresh.len());
    let unnamed = |voices: &[u32], active: &[bool; VOICES]| voices.is_empty() && active.contains(&true);

    let earlier = self.tail.len() - again;

    for (frame, active) in self.tail.iter_mut().skip(earlier).zip(&before[before.len() - again..]) {
      judge(&mut frame.voices, active);
      unnumbered.push(unnamed(&frame.voices, active));
      frames.push(frame.voices.clone());
    }

    for (samples, active) in fresh.iter().zip(new) {
      let mut voices = Vec::new();

      judge(&mut voices, active);
      unnumbered.push(unnamed(&voices, active));
      frames.push(voices.clone());
      self.tail.push_back(Frame {
        at: self.heard,
        samples: *samples,
        voices,
      });
      self.heard += 1;
    }

    if frames.iter().any(|voices| !voices.is_empty()) {
      self.spoke = now;
    }

    self.settle();

    Heard {
      tracker: self.id,
      before: again,
      frames,
      unnumbered,
    }
  }

  // Moves the frames that left the tail into the memory where speech is near them, and trims the memory to the latest
  // speech and each voice's own latest.
  fn settle(&mut self) {
    while self.tail.len() > self.rules.tail {
      let Some(frame) = self.tail.pop_front() else {
        break;
      };
      let near = |other: &Frame| !other.voices.is_empty() && other.at.abs_diff(frame.at) <= AROUND;

      if !frame.voices.is_empty()
        || self.memory.iter().rev().take_while(|other| other.at + AROUND >= frame.at).any(near)
        || self.tail.iter().take_while(|other| other.at <= frame.at + AROUND).any(near)
      {
        self.memory.push(frame);
      }
    }

    let latest = self.memory.len().saturating_sub(self.rules.memory);
    let mut own: BTreeSet<usize> = BTreeSet::new();

    for voice in 1..=self.voices {
      own.extend(
        self
          .memory
          .iter()
          .enumerate()
          .rev()
          .filter(|(_, frame)| frame.voices.contains(&voice))
          .take(self.rules.voice_memory)
          .map(|(at, _)| at),
      );
    }

    let mut at = 0;

    self.memory.retain(|_| {
      let kept = at >= latest || own.contains(&at);

      at += 1;
      kept
    });
  }
}

fn sound_of<'a>(frames: impl Iterator<Item = &'a [i16; FRAME_SAMPLES]>) -> Vec<f32> {
  frames.flatten().map(|&sample| f32::from(sample) / 32_768.0).collect()
}

/// The trackers of the talks heard, by the talk's name, so that a talk's voices outlast the socket it is heard over.
#[derive(Clone, Debug, Default)]
pub struct Trackers(Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<Tracker>>>>>);

impl Trackers {
  /// The tracker of `talk`, a new one where none is kept at `now`.
  pub fn of(&self, talk: &str, rules: Rules, now: Instant) -> Arc<tokio::sync::Mutex<Tracker>> {
    let mut talks = self.0.lock().unwrap_or_else(PoisonError::into_inner);

    // One being heard into is kept, whenever its talk last spoke.
    talks.retain(|_, held| {
      held.try_lock().map_or(true, |tracker| now.duration_since(tracker.spoke) < rules.forget)
    });

    Arc::clone(
      talks
        .entry(talk.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(Tracker::new(rules, now)))),
    )
  }
}
