//! The two models a live talk is listened to with, ONNX graphs run in this process that take 16 kHz samples: the
//! diarizer, which tells for every 10 ms which of its eight voices are speaking, and the sound tagger, which answers
//! how probable each AudioSet class is (`install.toml`, `live-models`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use ort::session::Session;
use ort::value::Tensor;

use super::runtime;
use super::turn::SAMPLE_RATE;

const INTRA_THREADS: usize = 4;
/// The voices the diarizer tells apart within one sound.
pub const VOICES: usize = 8;
/// The AudioSet classes the sound tagger answers for.
pub const CLASSES: usize = 527;
/// The samples one of the diarizer's frames stands for.
pub const FRAME_SAMPLES: usize = SAMPLE_RATE as usize / 100;

/// What listens to a live talk. A sound is at least 200 samples.
pub trait Ears: std::fmt::Debug + Send + Sync {
  /// Which voices speak in each whole frame of `samples`, heard by the diarizer in `file`. A voice's place holds
  /// for this sound alone.
  fn voices(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<[bool; VOICES]>, String>>;

  /// The probability of each class in `samples`, heard by the tagger in `file`.
  fn sounds(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<f32>, String>>;
}

/// The ears the service's talks are listened to with.
#[derive(Clone, Debug)]
pub struct LiveEars(pub Arc<dyn Ears>);

impl Default for LiveEars {
  fn default() -> Self {
    Self(Arc::new(LiveModels::default()))
  }
}

type Held = Arc<Mutex<Option<Session>>>;

/// The two models' sessions, each opened from its file on the first sound it hears and kept for the process, and each
/// behind its own lock, so that neither waits on the other.
#[derive(Clone, Debug, Default)]
pub struct LiveModels {
  diarizer: Held,
  tagger: Held,
}

impl Ears for LiveModels {
  fn voices(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<[bool; VOICES]>, String>> {
    Box::pin(async move {
      let frames = samples.len() / FRAME_SAMPLES;
      let logits = heard(&self.diarizer, file, "diarizer", samples).await?;

      if logits.len() % VOICES != 0 || logits.len() < frames * VOICES {
        return Err(format!("the diarizer answered {} values for {frames} frames", logits.len()));
      }

      Ok(
        logits
          .as_chunks::<VOICES>()
          .0
          .iter()
          .take(frames)
          .map(|frame| std::array::from_fn(|voice| frame[voice] > 0.0))
          .collect(),
      )
    })
  }

  fn sounds(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<Vec<f32>, String>> {
    Box::pin(async move {
      let probabilities = heard(&self.tagger, file, "sound", samples).await?;

      if probabilities.len() != CLASSES {
        return Err(format!("the sound model answered {} classes", probabilities.len()));
      }

      Ok(probabilities)
    })
  }
}

// The first output of the model in `file`, over `samples`.
async fn heard(
  held: &Held,
  file: PathBuf,
  model: &'static str,
  samples: Vec<f32>,
) -> Result<Vec<f32>, String> {
  let held = Arc::clone(held);
  let failed = move |why: String| format!("the {model} model did not run: {why}");

  tokio::task::spawn_blocking(move || {
    let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
    let session = match &mut *held {
      Some(session) => session,
      empty => empty.insert(runtime::opened(&file, model, Some(INTRA_THREADS))?),
    };

    run(session, samples).map_err(|why| failed(why.to_string()))
  })
  .await
  .map_err(|why| failed(why.to_string()))?
}

fn run(session: &mut Session, samples: Vec<f32>) -> ort::Result<Vec<f32>> {
  let input = Tensor::from_array(([1, samples.len()], samples))?;
  let outputs = session.run(ort::inputs!["samples" => input])?;
  let (_, values) = outputs[0].try_extract_tensor::<f32>()?;

  Ok(values.to_vec())
}
