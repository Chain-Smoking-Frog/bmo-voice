//! What the turn model is fed (`src/speech/turn.rs`): the spectrum of a sound, against values the model's own
//! extractor made of the same one.

use bmo_voice::speech::turn::{FRAMES, MELS, SAMPLE_RATE, features};

/// The first ten frames of each mel band, as the model's extractor makes them of `sweeps(8 s)`.
const EXPECTED: &str = include_str!("turn_features.json");

const EIGHT_SECONDS: usize = 8 * SAMPLE_RATE as usize;

/// A 50 Hz to 7.9 kHz sine sweep every tenth of a second, so that every frame holds every band.
fn sweeps(count: usize) -> Vec<f32> {
  (0..count)
    .map(|at| {
      let t = (at % 1_600) as f64 / f64::from(SAMPLE_RATE);
      let turns = 50.0 * t + (7_900.0 - 50.0) * t * t / (2.0 * 0.1);

      (0.5 * (std::f64::consts::TAU * turns).sin()) as f32
    })
    .collect()
}

#[test]
fn the_spectrum_is_the_one_the_models_extractor_makes() {
  let expected: Vec<Vec<f32>> = serde_json::from_str(EXPECTED).expect("the fixture reads");
  let made = features(&sweeps(EIGHT_SECONDS));

  assert_eq!((made.len(), expected.len()), (MELS * FRAMES, MELS));

  for (mel, row) in expected.iter().enumerate() {
    for (frame, &value) in row.iter().enumerate() {
      let got = made[mel * FRAMES + frame];

      assert!((got - value).abs() < 1e-3, "mel {mel} frame {frame}: {got} for {value}");
    }
  }
}

#[test]
fn a_short_sound_has_zeros_before_it_and_a_long_one_keeps_its_last_eight_seconds() {
  let short = sweeps(SAMPLE_RATE as usize);
  let mut padded = vec![0.0; EIGHT_SECONDS - short.len()];
  padded.extend(&short);

  assert_eq!(features(&short), features(&padded));

  let long: Vec<f32> = [vec![0.9; 3_000], sweeps(EIGHT_SECONDS)].concat();

  assert_eq!(features(&long), features(&long[3_000..]));
}
