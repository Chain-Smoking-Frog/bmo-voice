//! The speaker model: who spoke a sound, judged from a speaker embedding made by an ONNX model run in this process
//! (`docs/boundary-api.md`, 「The policy」). A sound's speaker is a registered person where the embedding scores
//! above the threshold and ahead of the next person, else an unknown voice, numbered within the talk the sound was
//! spoken in and kept in memory only until the talk goes quiet. A talk keeps each utterance's embedding, so that a
//! person's print can be learned from what they said in it.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ort::session::Session;
use ort::value::Tensor;
use sea_orm::DatabaseConnection;

use super::runtime;
use super::turn::SAMPLE_RATE;
use crate::policy::POLICY;
use crate::store::voiceprints::{self, Addition, Seal};

const INTRA_THREADS: usize = 4;

/// What a judgement is held to.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
  /// The score the best registered person must reach.
  pub threshold: f32,
  /// The score a judged utterance must reach against a voice of its talk to join it.
  pub talk_threshold: f32,
  /// How far the best score must stand over the next person's.
  pub margin: f32,
  /// How long a talk nobody spoke in is kept.
  pub forget: Duration,
  /// The most utterances a talk keeps the embeddings of, the oldest let go first.
  pub utterances_most: usize,
  /// The score an expected person must reach against all a live voice has said, and how far ahead of anyone else.
  pub expected_threshold: f32,
  pub expected_margin: f32,
  /// The seconds a live voice has spoken from which it may be named as expected, and no more is told of it.
  pub settle_seconds: f64,
  /// The score one part must reach against its person to be sure to be theirs.
  pub sure_threshold: f32,
}

impl Rules {
  /// The policy's values (`policy/voice.toml`).
  pub fn policy() -> Self {
    let speakers = &POLICY.speakers;

    Self {
      threshold: speakers.threshold,
      talk_threshold: speakers.talk_threshold,
      margin: speakers.margin,
      forget: Duration::from_secs(speakers.talk_forget_minutes * 60),
      utterances_most: speakers.talk_utterances_most,
      expected_threshold: speakers.expected_threshold,
      expected_margin: speakers.expected_margin,
      settle_seconds: speakers.settle_seconds,
      sure_threshold: speakers.sure_threshold,
    }
  }
}

/// A registered person: the key they are kept under and their unit embedding.
#[derive(Clone, Debug)]
pub struct Enrolled {
  pub key: String,
  pub print: Vec<f32>,
}

/// Who spoke a sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
  /// The key of a registered person.
  Known(String),
  /// The number of an unknown voice, from 1, within the talk.
  Unknown(u32),
}

/// What a judgement found.
#[derive(Clone, Debug, PartialEq)]
pub struct Judged {
  pub who: Who,
  /// The best score against the registered people, none where nobody is registered.
  pub score: Option<f32>,
  /// How many different voices the talk has heard so far, this one included.
  pub voices: usize,
  /// The number the utterance is kept under, never given twice, across restarts of the process too.
  pub utterance: u64,
  /// Whether it is sure to be the person it is judged to be.
  pub sure: bool,
}

/// A voice of a live talk as a tracker numbers it; a number holds for that tracker alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tracked {
  pub tracker: u64,
  pub number: u32,
}

/// What a voice said in one part of a live talk, and whom it may be.
#[derive(Clone, Copy, Debug)]
pub struct Said<'a> {
  pub enrolled: &'a [Enrolled],
  /// The keys of the people the talk's caller expects to hear.
  pub expected: &'a [String],
  /// The embedding of what the voice itself said, none where that was too short to make one.
  pub print: Option<&'a [f32]>,
  pub seconds: f64,
}

/// Who a voice of a live talk is, as far as it has been told.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
  /// The key of the registered person it is.
  pub key: Option<String>,
  /// Its number among the talk's unknown voices, given when a part of it is kept while it is nobody's.
  pub unknown: Option<u32>,
  /// The best score of this part against the registered people.
  pub score: Option<f32>,
  pub voices: usize,
  /// The number the part's words are learned by, where they were embedded and kept.
  pub utterance: Option<u64>,
  /// Whether no more is to be told of who it is.
  pub settled: bool,
  /// Whether this part is sure enough to be its person's to be added to their print.
  pub sure: bool,
}

/// Why utterances cannot be learned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unlearnable {
  /// The talk does not keep the utterance of this number.
  Gone(u64),
  /// The utterance of this number is another person's.
  Others(u64),
}

/// Whether a sound of `samples` 16 kHz samples is long enough to be judged.
pub fn long_enough(samples: usize, min_seconds: f64) -> bool {
  samples as f64 / f64::from(SAMPLE_RATE) >= min_seconds
}

/// An embedding brought to unit length, so that the dot product of two is their cosine.
pub fn unit(mut embedding: Vec<f32>) -> Vec<f32> {
  let length = embedding.iter().map(|value| value * value).sum::<f32>().sqrt();

  if length > 0.0 {
    embedding.iter_mut().for_each(|value| *value /= length);
  }

  embedding
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
  a.iter().zip(b).map(|(a, b)| a * b).sum()
}

// Every registered person's score against the embedding, the best first.
fn ranked<'a>(enrolled: &'a [Enrolled], embedding: &[f32]) -> Vec<(f32, &'a str)> {
  let mut scores: Vec<(f32, &str)> =
    enrolled.iter().map(|one| (dot(&one.print, embedding), one.key.as_str())).collect();

  scores.sort_by(|a, b| b.0.total_cmp(&a.0));
  scores
}

// The best person, where they reach `threshold` and stand `margin` ahead of the next.
fn clear<'a>(scores: &[(f32, &'a str)], threshold: f32, margin: f32) -> Option<&'a str> {
  scores.first().and_then(|&(score, key)| {
    let ahead = scores.get(1).map_or(f32::INFINITY, |(next, _)| score - next);

    (score >= threshold && ahead >= margin).then_some(key)
  })
}

// The embedding added to a voice's running sum, weighted.
fn add(sum: &mut Vec<f32>, embedding: &[f32], weight: f32) {
  sum.resize(sum.len().max(embedding.len()), 0.0);
  sum.iter_mut().zip(embedding).for_each(|(sum, value)| *sum += weight * value);
}

// One voice a talk has heard: the running sum of its embeddings, the key it is bound to once an utterance of it was
// judged or learned as a person's, its number while it was nobody's, and for a voice a tracker tells apart the
// tracker's number and the seconds it has spoken.
#[derive(Debug)]
struct Voice {
  id: u32,
  sum: Vec<f32>,
  key: Option<String>,
  unknown: Option<u32>,
  tracked: Option<u32>,
  seconds: f64,
}

#[derive(Debug)]
struct Utterance {
  number: u64,
  voice: u32,
  embedding: Vec<f32>,
  seconds: f64,
  learned: bool,
}

// What a talk has heard: its voices and its latest utterances.
#[derive(Debug, Default)]
struct Talk {
  used: Option<Instant>,
  voices: Vec<Voice>,
  utterances: VecDeque<Utterance>,
  voices_made: u32,
  unknowns_made: u32,
  /// The tracker whose numbers the tracked voices hold.
  tracker: u64,
}

// Who a voice is judged to be by one part, before anything is written down.
struct Naming {
  key: Option<String>,
  score: Option<f32>,
  settled: bool,
  sure: bool,
}

impl Talk {
  fn judge(
    &mut self,
    enrolled: &[Enrolled],
    embedding: &[f32],
    seconds: f64,
    number: u64,
    rules: Rules,
    now: Instant,
  ) -> Judged {
    self.used = Some(now);

    let scores = ranked(enrolled, embedding);
    let best = scores.first().map(|(score, _)| *score);
    let printed = clear(&scores, rules.threshold, rules.margin);
    let heard = match printed {
      Some(key) => self
        .nearest(embedding, rules.talk_threshold, |voice| {
          voice.key.as_deref().is_none_or(|held| held == key)
        })
        .or_else(|| self.voices.iter().position(|voice| voice.key.as_deref() == Some(key))),
      None => self.nearest(embedding, rules.talk_threshold, |_| true),
    };
    let at = heard.unwrap_or_else(|| self.begin());
    let voice = &mut self.voices[at];

    add(&mut voice.sum, embedding, 1.0);

    if let Some(key) = printed {
      voice.key = Some(key.to_owned());
    }

    let who = match &voice.key {
      Some(key) => Who::Known(key.clone()),
      None => Who::Unknown(*voice.unknown.get_or_insert_with(|| {
        self.unknowns_made += 1;
        self.unknowns_made
      })),
    };
    let sure = match &who {
      Who::Known(key) => {
        printed == Some(key)
          || scores.iter().any(|&(score, one)| one == key && score >= rules.sure_threshold)
      }
      Who::Unknown(_) => false,
    };
    let id = voice.id;

    self.keep(number, id, embedding, seconds, rules);

    Judged {
      who,
      score: best,
      voices: self.count(),
      utterance: number,
      sure,
    }
  }

  fn begin(&mut self) -> usize {
    self.voices_made += 1;
    self.voices.push(Voice {
      id: self.voices_made,
      sum: Vec::new(),
      key: None,
      unknown: None,
      tracked: None,
      seconds: 0.0,
    });
    self.voices.len() - 1
  }

  fn keep(&mut self, number: u64, voice: u32, embedding: &[f32], seconds: f64, rules: Rules) {
    self.utterances.push_back(Utterance {
      number,
      voice,
      embedding: embedding.to_vec(),
      seconds,
      learned: false,
    });

    while self.utterances.len() > rules.utterances_most {
      self.utterances.pop_front();
    }
  }

  fn tracked(&self, voice: Tracked) -> Option<usize> {
    (self.tracker == voice.tracker)
      .then(|| self.voices.iter().position(|one| one.tracked == Some(voice.number)))
      .flatten()
  }

  // A person it was told to be stays, unless this part is clearly another's. An expected one is judged by all the
  // voice has said, this part included, against everyone registered.
  fn naming(&self, held: Option<&Voice>, said: Said<'_>, rules: Rules) -> Naming {
    let scores = said.print.map(|print| ranked(said.enrolled, print)).unwrap_or_default();
    let printed = clear(&scores, rules.threshold, rules.margin);
    let mut sum = held.map_or_else(Vec::new, |voice| voice.sum.clone());
    let mut seconds = held.map_or(0.0, |voice| voice.seconds);

    if let Some(print) = said.print {
      add(&mut sum, print, said.seconds as f32);
      seconds += said.seconds;
    }

    let enough = seconds >= rules.settle_seconds;
    let gathered = if enough { ranked(said.enrolled, &unit(sum)) } else { Vec::new() };
    let expected = clear(&gathered, rules.expected_threshold, rules.expected_margin)
      .filter(|&key| said.expected.iter().any(|one| one == key));
    let key = printed.or_else(|| held.and_then(|voice| voice.key.as_deref())).or(expected);
    let sure = key.is_some_and(|key| {
      printed == Some(key) || scores.iter().any(|&(score, one)| one == key && score >= rules.sure_threshold)
    });

    Naming {
      key: key.map(str::to_owned),
      score: scores.first().map(|(score, _)| *score),
      settled: key.is_some() || enough,
      sure,
    }
  }

  // A part of a tracked voice written down, its embedding under `number`.
  fn name(&mut self, voice: Tracked, said: Said<'_>, number: u64, rules: Rules, now: Instant) -> Named {
    self.used = Some(now);

    if self.tracker != voice.tracker {
      self.tracker = voice.tracker;
      self.voices.iter_mut().for_each(|one| one.tracked = None);
    }

    let held = self.tracked(voice);
    let naming = self.naming(held.map(|at| &self.voices[at]), said, rules);
    let at = held.unwrap_or_else(|| self.begin());
    let one = &mut self.voices[at];

    one.tracked = Some(voice.number);

    if let Some(print) = said.print {
      add(&mut one.sum, print, said.seconds as f32);
      one.seconds += said.seconds;
    }

    if naming.key.is_some() {
      one.key.clone_from(&naming.key);
    } else {
      one.unknown.get_or_insert_with(|| {
        self.unknowns_made += 1;
        self.unknowns_made
      });
    }

    let (id, unknown) = (one.id, one.key.is_none().then_some(one.unknown).flatten());
    let utterance = said.print.map(|print| {
      self.keep(number, id, print, said.seconds, rules);
      number
    });

    Named {
      key: naming.key,
      unknown,
      score: naming.score,
      voices: self.count(),
      utterance,
      settled: naming.settled,
      sure: naming.sure,
    }
  }

  // Who a tracked voice seems to be while it speaks, nothing written down.
  fn guess(&self, voice: Tracked, said: Said<'_>, rules: Rules) -> Named {
    let held = self.tracked(voice).map(|at| &self.voices[at]);
    let naming = self.naming(held, said, rules);

    Named {
      unknown: held.and_then(|one| one.unknown).filter(|_| naming.key.is_none()),
      key: naming.key,
      score: naming.score,
      voices: self.count(),
      utterance: None,
      settled: naming.settled,
      sure: naming.sure,
    }
  }

  // The voice the embedding is nearest to among those `of` admits, where it reaches the threshold.
  fn nearest(&self, embedding: &[f32], threshold: f32, of: impl Fn(&Voice) -> bool) -> Option<usize> {
    self
      .voices
      .iter()
      .enumerate()
      .filter(|(_, voice)| of(voice))
      .map(|(at, voice)| {
        let length = dot(&voice.sum, &voice.sum).sqrt().max(f32::MIN_POSITIVE);

        (at, dot(&voice.sum, embedding) / length)
      })
      .filter(|(_, score)| *score >= threshold)
      .max_by(|a, b| a.1.total_cmp(&b.1))
      .map(|(at, _)| at)
  }

  // A person counts once however many voices are bound to them.
  fn count(&self) -> usize {
    let people: BTreeSet<&str> = self.voices.iter().filter_map(|voice| voice.key.as_deref()).collect();

    people.len() + self.voices.iter().filter(|voice| voice.key.is_none()).count()
  }

  fn voice_of(&self, utterance: &Utterance) -> Option<&Voice> {
    self.voices.iter().find(|voice| voice.id == utterance.voice)
  }

  fn learnable(&self, key: &str, numbers: &BTreeSet<u64>) -> Result<Addition, Unlearnable> {
    let mut addition = Addition {
      sum: Vec::new(),
      count: 0,
      seconds: 0.0,
    };

    for &number in numbers {
      let utterance = self
        .utterances
        .iter()
        .find(|one| one.number == number)
        .ok_or(Unlearnable::Gone(number))?;
      let held = self.voice_of(utterance).and_then(|voice| voice.key.as_deref());

      if held.is_some_and(|held| held != key) {
        return Err(Unlearnable::Others(number));
      }

      if utterance.learned {
        continue;
      }

      addition.sum.resize(utterance.embedding.len(), 0.0);
      addition.sum.iter_mut().zip(&utterance.embedding).for_each(|(sum, value)| *sum += value);
      addition.count += 1;
      addition.seconds += utterance.seconds;
    }

    Ok(addition)
  }

  fn learned(&mut self, key: &str, numbers: &BTreeSet<u64>) {
    for utterance in self.utterances.iter_mut().filter(|one| numbers.contains(&one.number)) {
      utterance.learned = true;

      if let Some(voice) = self.voices.iter_mut().find(|voice| voice.id == utterance.voice) {
        voice.key.get_or_insert_with(|| key.to_owned());
      }
    }
  }

  // Everything bound to a person, dropped.
  fn forget(&mut self, key: &str) {
    self.voices.retain(|voice| voice.key.as_deref() != Some(key));

    let voices = &self.voices;

    self.utterances.retain(|one| voices.iter().any(|voice| voice.id == one.voice));
  }
}

/// The speaker model's session, opened from its file on the first sound embedded and kept for the process, the
/// talks the voices heard in are told apart in, and the registered people's prints opened from the store once and
/// kept in memory until a person is registered again or deleted; a file that did not open is tried again on the next
/// sound.
#[derive(Clone, Debug, Default)]
pub struct Speakers {
  model: Arc<Mutex<Option<Session>>>,
  talks: Arc<Mutex<HashMap<String, Talk>>>,
  utterances_made: Arc<Numbers>,
  prints: Arc<Prints>,
  writing: Arc<tokio::sync::Mutex<()>>,
}

// The next utterance's number. It starts from the clock, so a caller holding a number from before a restart names no
// later utterance by it, and stays exact as a JSON number.
#[derive(Debug)]
struct Numbers(AtomicU64);

impl Default for Numbers {
  fn default() -> Self {
    Self(AtomicU64::new(crate::now_ms().unsigned_abs() * 1000))
  }
}

// The registered people's opened prints, none until they are first read; never shown, not even by `Debug`.
#[derive(Default)]
struct Prints(tokio::sync::Mutex<Option<BTreeMap<String, Vec<f32>>>>);

impl std::fmt::Debug for Prints {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Prints(..)")
  }
}

impl Speakers {
  /// The unit embedding of `samples`, made with the model in `file`.
  pub async fn embed(&self, file: PathBuf, samples: Vec<f32>) -> Result<Vec<f32>, String> {
    let held = Arc::clone(&self.model);

    tokio::task::spawn_blocking(move || {
      let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
      let session = match &mut *held {
        Some(session) => session,
        empty => empty.insert(runtime::opened(&file, "speaker", Some(INTRA_THREADS))?),
      };

      run(session, samples)
        .map(unit)
        .map_err(|why| format!("the speaker model did not run: {why}"))
    })
    .await
    .map_err(|why| format!("the speaker model did not run: {why}"))?
  }

  /// The registered people of `model`, their prints opened with `seal`: from memory where they stand there, else read
  /// from the store and kept. A row that does not open under the seal is read as no registration.
  pub async fn enrolled(
    &self,
    db: &DatabaseConnection,
    seal: &Seal,
    model: &str,
  ) -> Result<Vec<Enrolled>, String> {
    let mut held = self.prints.0.lock().await;

    if held.is_none() {
      let rows = voiceprints::of_model(db, model).await.map_err(|why| why.to_string())?;

      *held = Some(
        rows
          .iter()
          .filter_map(|row| seal.open(row).ok().map(|sum| (row.key.clone(), unit(sum))))
          .collect(),
      );
    }

    Ok(
      held
        .iter()
        .flatten()
        .map(|(key, print)| Enrolled {
          key: key.clone(),
          print: print.clone(),
        })
        .collect(),
    )
  }

  /// A person's print, taken into memory where the registered people are held there.
  pub async fn enrol(&self, key: &str, print: Vec<f32>) {
    if let Some(held) = &mut *self.prints.0.lock().await {
      held.insert(key.to_owned(), print);
    }
  }

  /// Held while a print is written or deleted, so that memory follows the store in the store's order.
  pub async fn writing(&self) -> tokio::sync::MutexGuard<'_, ()> {
    self.writing.lock().await
  }

  /// A person's print, dropped from memory at once, and the person from every talk that heard them.
  pub async fn forget(&self, key: &str) {
    if let Some(held) = &mut *self.prints.0.lock().await {
      held.remove(key);
    }

    let mut talks = self.talks.lock().unwrap_or_else(PoisonError::into_inner);

    talks.values_mut().for_each(|talk| talk.forget(key));
  }

  /// How many different voices the talk `talk` has heard so far.
  pub fn voices(&self, talk: &str) -> usize {
    let talks = self.talks.lock().unwrap_or_else(PoisonError::into_inner);

    talks.get(talk).map_or(0, Talk::count)
  }

  /// Who spoke the sound of `seconds` whose unit embedding this is, in the talk `talk`, against the registered people.
  pub fn judge(
    &self,
    talk: &str,
    enrolled: &[Enrolled],
    embedding: &[f32],
    seconds: f64,
    rules: Rules,
    now: Instant,
  ) -> Judged {
    let mut talks = self.talks(rules, now);
    let number = self.utterances_made.0.fetch_add(1, Ordering::Relaxed);

    talks
      .entry(talk.to_owned())
      .or_default()
      .judge(enrolled, embedding, seconds, number, rules, now)
  }

  /// Who the tracked voice of a part that is kept is, the part written down in the talk.
  pub fn name(&self, talk: &str, voice: Tracked, said: Said<'_>, rules: Rules, now: Instant) -> Named {
    let mut talks = self.talks(rules, now);
    let number = self.utterances_made.0.fetch_add(1, Ordering::Relaxed);

    talks.entry(talk.to_owned()).or_default().name(voice, said, number, rules, now)
  }

  /// Who the tracked voice seems to be while it speaks; the talk stays as it was.
  pub fn guess(&self, talk: &str, voice: Tracked, said: Said<'_>, rules: Rules, now: Instant) -> Named {
    match self.talks(rules, now).get(talk) {
      Some(held) => held.guess(voice, said, rules),
      None => Talk::default().guess(voice, said, rules),
    }
  }

  /// What the utterances of these numbers would add to the print of `key`, those already learned adding nothing.
  pub fn learnable(
    &self,
    talk: &str,
    key: &str,
    numbers: &BTreeSet<u64>,
    rules: Rules,
    now: Instant,
  ) -> Result<Addition, Unlearnable> {
    match (self.talks(rules, now).get(talk), numbers.first()) {
      (Some(held), _) => held.learnable(key, numbers),
      (None, first) => Err(Unlearnable::Gone(first.copied().unwrap_or_default())),
    }
  }

  /// The utterances marked as learned into the print of `key`, their voices bound to it.
  pub fn learned(&self, talk: &str, key: &str, numbers: &BTreeSet<u64>, now: Instant) {
    let mut talks = self.talks.lock().unwrap_or_else(PoisonError::into_inner);

    if let Some(held) = talks.get_mut(talk) {
      held.used = Some(now);
      held.learned(key, numbers);
    }
  }

  // The talks still kept at `now`.
  fn talks(&self, rules: Rules, now: Instant) -> std::sync::MutexGuard<'_, HashMap<String, Talk>> {
    let mut talks = self.talks.lock().unwrap_or_else(PoisonError::into_inner);

    talks
      .retain(|_, held| held.used.is_some_and(|used| now.saturating_duration_since(used) < rules.forget));
    talks
  }
}

fn run(session: &mut Session, samples: Vec<f32>) -> ort::Result<Vec<f32>> {
  let input = Tensor::from_array(([1, samples.len()], samples))?;
  let outputs = session.run(ort::inputs!["samples" => input])?;
  let (_, values) = outputs[0].try_extract_tensor::<f32>()?;

  Ok(values.to_vec())
}
