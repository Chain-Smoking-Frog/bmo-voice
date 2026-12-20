//! The speaker model: who spoke a sound, judged from a speaker embedding made by an ONNX model run in this process
//! (`docs/boundary-api.md`, 「The policy」). A sound's speaker is a registered person where the embedding scores
//! above the threshold and ahead of the next person, else an unknown voice, numbered within the talk the sound was
//! spoken in and kept in memory only until the talk goes quiet.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use sea_orm::DatabaseConnection;

use super::turn::SAMPLE_RATE;
use crate::policy::POLICY;
use crate::store::voiceprints::{self, Seal};

const INTRA_THREADS: usize = 4;

/// What a judgement is held to.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
  /// The score the best registered person must reach.
  pub threshold: f32,
  /// How far the best score must stand over the next person's.
  pub margin: f32,
  /// How long a talk nobody spoke in is kept.
  pub forget: Duration,
}

impl Rules {
  /// The policy's values (`policy/voice.toml`).
  pub fn policy() -> Self {
    let speakers = &POLICY.speakers;

    Self {
      threshold: speakers.threshold,
      margin: speakers.margin,
      forget: Duration::from_secs(speakers.talk_forget_minutes * 60),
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

// What a talk has heard: the registered people, and one running sum of embeddings for each unknown voice.
#[derive(Debug, Default)]
struct Talk {
  used: Option<Instant>,
  keys: BTreeSet<String>,
  unknowns: Vec<Vec<f32>>,
}

impl Talk {
  fn judge(&mut self, enrolled: &[Enrolled], embedding: &[f32], rules: Rules, now: Instant) -> Judged {
    self.used = Some(now);

    let mut scores: Vec<(f32, &str)> =
      enrolled.iter().map(|one| (dot(&one.print, embedding), one.key.as_str())).collect();

    scores.sort_by(|a, b| b.0.total_cmp(&a.0));

    let best = scores.first().map(|(score, _)| *score);

    if let Some(&(score, key)) = scores.first() {
      let ahead = scores.get(1).map_or(f32::INFINITY, |(next, _)| score - next);

      if score >= rules.threshold && ahead >= rules.margin {
        self.keys.insert(key.to_owned());

        return Judged {
          who: Who::Known(key.to_owned()),
          score: best,
          voices: self.keys.len() + self.unknowns.len(),
        };
      }
    }

    let number = match self.nearest_unknown(embedding, rules.threshold) {
      Some(at) => at,
      None => {
        self.unknowns.push(vec![0.0; embedding.len()]);
        self.unknowns.len() - 1
      }
    };

    self.unknowns[number].iter_mut().zip(embedding).for_each(|(sum, value)| *sum += value);

    Judged {
      who: Who::Unknown(number as u32 + 1),
      score: best,
      voices: self.keys.len() + self.unknowns.len(),
    }
  }

  // The unknown voice the embedding is nearest to, where it reaches the threshold.
  fn nearest_unknown(&self, embedding: &[f32], threshold: f32) -> Option<usize> {
    self
      .unknowns
      .iter()
      .enumerate()
      .map(|(at, sum)| (at, dot(sum, embedding) / dot(sum, sum).sqrt().max(f32::MIN_POSITIVE)))
      .filter(|(_, score)| *score >= threshold)
      .max_by(|a, b| a.1.total_cmp(&b.1))
      .map(|(at, _)| at)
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
  prints: Arc<Prints>,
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
        empty => empty.insert(opened(&file)?),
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
          .filter_map(|row| seal.open(row).ok().map(|print| (row.key.clone(), print)))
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

  /// A person's print, dropped from memory at once, and the person from every talk that heard them.
  pub async fn forget(&self, key: &str) {
    if let Some(held) = &mut *self.prints.0.lock().await {
      held.remove(key);
    }

    let mut talks = self.talks.lock().unwrap_or_else(PoisonError::into_inner);

    talks.values_mut().for_each(|talk| {
      talk.keys.remove(key);
    });
  }

  /// How many different voices the talk `talk` has heard so far.
  pub fn voices(&self, talk: &str) -> usize {
    let talks = self.talks.lock().unwrap_or_else(PoisonError::into_inner);

    talks.get(talk).map_or(0, |held| held.keys.len() + held.unknowns.len())
  }

  /// Who spoke the sound whose unit embedding this is, in the talk `talk`, against the registered people.
  pub fn judge(
    &self,
    talk: &str,
    enrolled: &[Enrolled],
    embedding: &[f32],
    rules: Rules,
    now: Instant,
  ) -> Judged {
    let mut talks = self.talks.lock().unwrap_or_else(PoisonError::into_inner);

    talks
      .retain(|_, held| held.used.is_some_and(|used| now.saturating_duration_since(used) < rules.forget));
    talks.entry(talk.to_owned()).or_default().judge(enrolled, embedding, rules, now)
  }
}

fn opened(file: &Path) -> Result<Session, String> {
  if !file.is_file() {
    return Err(format!("the speaker model is not installed: there is no {}", file.display()));
  }

  let session = || -> ort::Result<Session> {
    let environment = super::runtime::environment()?;

    Session::builder(&environment)?
      .with_optimization_level(GraphOptimizationLevel::All)?
      .with_inter_threads(1)?
      .with_intra_threads(INTRA_THREADS)?
      .commit_from_file(file)
  };

  session().map_err(|why| format!("the speaker model did not open: {why}"))
}

fn run(session: &mut Session, samples: Vec<f32>) -> ort::Result<Vec<f32>> {
  let input = Tensor::from_array(([1, samples.len()], samples))?;
  let outputs = session.run(ort::inputs!["samples" => input])?;
  let (_, values) = outputs[0].try_extract_tensor::<f32>()?;

  Ok(values.to_vec())
}
