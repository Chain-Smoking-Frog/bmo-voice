//! What the diarizer's answer is read as (`src/speech/live_models.rs`), with a test model whose logits are the
//! samples themselves, eight to a row.

use std::path::PathBuf;

use bmo_voice::speech::live_models::{Ears, FRAME_SAMPLES, LiveModels, VOICES};

use super::support::lay_onnx_runtime;

#[tokio::test]
async fn a_voice_speaks_in_the_frames_its_logit_is_above_zero_one_frame_to_every_ten_milliseconds() {
  lay_onnx_runtime();

  let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/diarizer-samples-as-logits.onnx");
  let mut samples = vec![-1.0_f32; 3 * FRAME_SAMPLES + FRAME_SAMPLES / 2];
  samples[1] = 1.0;
  samples[VOICES + 7] = 0.5;
  samples[2 * VOICES] = 0.0;

  let heard = LiveModels::default().voices(file, samples).await.expect("the diarizer runs");

  let mut expected = vec![[false; VOICES]; 3];
  expected[0][1] = true;
  expected[1][7] = true;

  assert_eq!(heard, expected);
}
