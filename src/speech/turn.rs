//! The turn model (`GET /hearing-streams`): whether a speaker is done, judged from the sound of what they said, by an ONNX
//! model run in this process. The model reads the last eight seconds of 16 kHz sound as a Whisper log-mel spectrum
//! and answers the probability that the turn has ended.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use ort::session::Session;
use ort::value::Tensor;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use super::runtime;

/// The rate of the sound the model hears.
pub const SAMPLE_RATE: u32 = 16_000;
/// The sound the model judges: the last eight seconds, zeros before a shorter one.
const WINDOW: usize = 8 * SAMPLE_RATE as usize;
const FFT: usize = 400;
const HOP: usize = 160;
const BINS: usize = FFT / 2 + 1;
/// The mel bands of the spectrum.
pub const MELS: usize = 80;
/// The frames of the spectrum.
pub const FRAMES: usize = WINDOW / HOP;

/// 16 kHz mono samples as a WAV.
pub fn wav(samples: &[i16]) -> Vec<u8> {
  let spec = hound::WavSpec {
    channels: 1,
    sample_rate: SAMPLE_RATE,
    bits_per_sample: 16,
    sample_format: hound::SampleFormat::Int,
  };
  let mut file = Cursor::new(Vec::new());
  let written = hound::WavWriter::new(&mut file, spec).and_then(|mut writer| {
    for &sample in samples {
      writer.write_sample(sample)?;
    }

    writer.finalize()
  });

  written.expect("a WAV is written into memory");

  file.into_inner()
}

/// The samples of a 16 kHz mono 16-bit WAV, as the model hears them.
pub fn samples(sound: &[u8]) -> Result<Vec<f32>, String> {
  let unread = |why: hound::Error| format!("the sound is not a WAV: {why}");
  let mut reader = hound::WavReader::new(Cursor::new(sound)).map_err(unread)?;
  let spec = reader.spec();

  if (spec.channels, spec.sample_rate, spec.bits_per_sample, spec.sample_format)
    != (1, SAMPLE_RATE, 16, hound::SampleFormat::Int)
  {
    return Err("a sound is judged as a 16 kHz mono 16-bit WAV".to_owned());
  }

  let samples = reader
    .samples::<i16>()
    .map(|sample| sample.map(|sample| f32::from(sample) / 32_768.0))
    .collect::<Result<Vec<_>, _>>()
    .map_err(unread)?;

  if samples.is_empty() {
    return Err("a sound is judged from samples; this WAV holds none".to_owned());
  }

  Ok(samples)
}

/// The model's input for a sound: `MELS` rows of `FRAMES` values, row after row.
pub fn features(samples: &[f32]) -> Vec<f32> {
  let spectrum = &*SPECTRUM;
  let window = windowed(samples);
  // Half a frame mirrored onto each end, so that frame `n` is centred on sample `n * HOP`.
  let half = FFT / 2;
  let padded: Vec<f64> = (1..=half)
    .rev()
    .map(|at| window[at])
    .chain(window.iter().copied())
    .chain((1..=half).map(|at| window[WINDOW - 1 - at]))
    .collect();
  let mut mels = vec![0.0_f64; MELS * FRAMES];
  let mut buffer = vec![Complex::default(); FFT];

  for frame in 0..FRAMES {
    let heard = &padded[frame * HOP..frame * HOP + FFT];

    for ((slot, sample), weight) in buffer.iter_mut().zip(heard).zip(&spectrum.hann) {
      *slot = Complex::new(sample * weight, 0.0);
    }

    spectrum.fft.process(&mut buffer);

    for (mel, filter) in spectrum.filters.iter().enumerate() {
      let energy: f64 = filter.iter().zip(&buffer).map(|(weight, bin)| weight * bin.norm_sqr()).sum();

      mels[mel * FRAMES + frame] = energy.max(1e-10).log10();
    }
  }

  let floor = mels.iter().copied().fold(f64::NEG_INFINITY, f64::max) - 8.0;

  mels.into_iter().map(|value| ((value.max(floor) + 4.0) / 4.0) as f32).collect()
}

// The last `WINDOW` samples, zeros before a shorter sound, brought to zero mean and unit variance.
fn windowed(samples: &[f32]) -> Vec<f64> {
  let heard = &samples[samples.len().saturating_sub(WINDOW)..];
  let mut window = vec![0.0_f64; WINDOW - heard.len()];

  window.extend(heard.iter().map(|&sample| f64::from(sample)));

  let mean = window.iter().sum::<f64>() / WINDOW as f64;
  let variance = window.iter().map(|sample| (sample - mean).powi(2)).sum::<f64>() / WINDOW as f64;
  let scale = (variance + 1e-7).sqrt();

  window.iter_mut().for_each(|sample| *sample = (*sample - mean) / scale);
  window
}

// What every spectrum is made with: the periodic Hann window, the transform and the mel filters.
struct Spectrum {
  hann: Vec<f64>,
  fft: Arc<dyn Fft<f64>>,
  filters: Vec<[f64; BINS]>,
}

static SPECTRUM: LazyLock<Spectrum> = LazyLock::new(|| Spectrum {
  hann: (0..FFT)
    .map(|at| 0.5 - 0.5 * (std::f64::consts::TAU * at as f64 / FFT as f64).cos())
    .collect(),
  fft: FftPlanner::new().plan_fft_forward(FFT),
  filters: filters(),
});

// The Slaney mel scale, linear below 1 kHz and logarithmic above, and its inverse.
const MEL_HZ: f64 = 200.0 / 3.0;
const BREAK_HZ: f64 = 1_000.0;
const BREAK_MEL: f64 = BREAK_HZ / MEL_HZ;
const MELS_PER_E_FOLD: f64 = 27.0;

fn mel_of(hertz: f64) -> f64 {
  if hertz < BREAK_HZ {
    hertz / MEL_HZ
  } else {
    BREAK_MEL + (hertz / BREAK_HZ).ln() * MELS_PER_E_FOLD / 6.4_f64.ln()
  }
}

fn hertz_of(mel: f64) -> f64 {
  if mel < BREAK_MEL {
    mel * MEL_HZ
  } else {
    BREAK_HZ * ((mel - BREAK_MEL) * 6.4_f64.ln() / MELS_PER_E_FOLD).exp()
  }
}

// The triangular filters from 0 to 8000 Hz, each scaled to unit area (Slaney's normalisation).
fn filters() -> Vec<[f64; BINS]> {
  let top = mel_of(f64::from(SAMPLE_RATE) / 2.0);
  let edges: Vec<f64> = (0..MELS + 2).map(|at| hertz_of(top * at as f64 / (MELS + 1) as f64)).collect();

  edges
    .windows(3)
    .map(|edge| {
      let (low, peak, high) = (edge[0], edge[1], edge[2]);

      std::array::from_fn(|bin| {
        let hertz = bin as f64 * f64::from(SAMPLE_RATE) / FFT as f64;
        let rising = (hertz - low) / (peak - low);
        let falling = (high - hertz) / (high - peak);

        rising.min(falling).max(0.0) * 2.0 / (high - low)
      })
    })
    .collect()
}

/// What judges whether a speaker is done.
pub trait Judge: std::fmt::Debug + Send + Sync {
  /// The probability that the turn of `samples` has ended, judged with the model in `file`.
  fn judge(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<f32, String>>;
}

/// The judge the service's talks are judged by.
#[derive(Clone, Debug)]
pub struct Turns(pub Arc<dyn Judge>);

impl Default for Turns {
  fn default() -> Self {
    Self(Arc::new(TurnModel::default()))
  }
}

/// The turn model's session, opened from its file on the first sound judged and kept for the process; a file that
/// did not open is tried again on the next.
#[derive(Clone, Debug, Default)]
pub struct TurnModel(Arc<Mutex<Option<Session>>>);

impl Judge for TurnModel {
  fn judge(&self, file: PathBuf, samples: Vec<f32>) -> BoxFuture<'_, Result<f32, String>> {
    Box::pin(self.run_model(file, samples))
  }
}

impl TurnModel {
  async fn run_model(&self, file: PathBuf, samples: Vec<f32>) -> Result<f32, String> {
    let held = Arc::clone(&self.0);

    tokio::task::spawn_blocking(move || {
      let input = features(&samples);
      let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
      let session = match &mut *held {
        Some(session) => session,
        empty => empty.insert(runtime::opened(&file, "turn", None)?),
      };

      run(session, input).map_err(|why| format!("the turn model did not run: {why}"))
    })
    .await
    .map_err(|why| format!("the turn model did not run: {why}"))?
  }
}

fn run(session: &mut Session, input: Vec<f32>) -> ort::Result<f32> {
  let input = Tensor::from_array(([1, MELS, FRAMES], input))?;
  let outputs = session.run(ort::inputs!["input_features" => input])?;
  // The model's graph ends in its sigmoid, so its one value is the probability.
  let (_, values) = outputs[0].try_extract_tensor::<f32>()?;

  Ok(values[0])
}
