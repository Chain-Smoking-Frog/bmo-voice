//! What a talk's sounds are told as (`src/speech/sounds.rs`, `policy/sounds.toml`), from probabilities made up.

use std::collections::BTreeSet;

use bmo_voice::policy::POLICY;
use bmo_voice::speech::live_models::{CLASSES, FRAME_SAMPLES};
use bmo_voice::speech::sounds::{Sounds, TABLE, Told};
use bmo_voice::speech::tracker::Heard;

const STEP: usize = 6_400;
const DOG: usize = 74;
const SPEECH: usize = 0;

// Steps of 400 ms through the machine, the tagger answering `scores` for each window it is asked about.
fn hear(sounds: &mut Sounds, steps: usize, voiced: bool, scores: &[(usize, f32)]) -> Vec<Told> {
  let mut probabilities = vec![0.0; CLASSES];

  scores.iter().for_each(|&(class, score)| probabilities[class] = score);

  (0..steps)
    .filter_map(|_| {
      let heard = Heard {
        tracker: 1,
        before: 0,
        frames: vec![if voiced { vec![1] } else { Vec::new() }; STEP / FRAME_SAMPLES],
        unnumbered: vec![false; STEP / FRAME_SAMPLES],
      };

      sounds.hear(&[0; STEP], &heard);

      if sounds.window().is_some() {
        sounds.answered(&probabilities);
      }

      sounds.told()
    })
    .collect()
}

fn codes(told: &Told) -> Vec<&str> {
  told.sounds.iter().map(|sound| sound.code.as_str()).collect()
}

#[test]
fn a_sound_that_goes_on_is_told_once() {
  let mut sounds = Sounds::new(POLICY.live);
  let told = hear(&mut sounds, 50, false, &[(DOG, 0.8), (SPEECH, 0.9)]);

  assert_eq!(told.len(), 1, "{told:?}");
  assert_eq!(codes(&told[0]), ["dog"]);
  assert_eq!(told[0].from, 0);

  // Gone for less than half a minute, it is the same sound still.
  assert!(hear(&mut sounds, 50, false, &[]).is_empty());
  assert!(hear(&mut sounds, 50, false, &[(DOG, 0.8)]).is_empty());
  assert!(hear(&mut sounds, 90, false, &[]).is_empty());
  assert_eq!(hear(&mut sounds, 50, false, &[(DOG, 0.8)]).len(), 1);
}

#[test]
fn a_short_sound_is_told_once_it_has_ended_even_under_speech_and_holds_what_it_began_in_until_then() {
  let mut sounds = Sounds::new(POLICY.live);

  assert!(hear(&mut sounds, 3, false, &[(DOG, 0.5)]).is_empty());
  assert_eq!(sounds.needed_from(), 0);

  let told = hear(&mut sounds, 10, true, &[]);

  assert_eq!(told.len(), 1, "{told:?}");
  assert!(told[0].from == 0 && told[0].to <= 3 * STEP as u64, "{told:?}");
  assert!(sounds.needed_from() > told[0].from);
}

#[test]
fn a_class_under_the_start_or_with_no_code_is_never_told() {
  let mut sounds = Sounds::new(POLICY.live);

  assert!(hear(&mut sounds, 30, false, &[(DOG, 0.29), (SPEECH, 0.99)]).is_empty());
}

#[test]
fn nobody_is_asked_about_sound_somebody_speaks_in() {
  let mut sounds = Sounds::new(POLICY.live);

  assert!(hear(&mut sounds, 30, true, &[(DOG, 0.9)]).is_empty());
}

#[test]
fn one_telling_names_the_three_likeliest() {
  let mut sounds = Sounds::new(POLICY.live);
  let told = hear(&mut sounds, 30, false, &[(DOG, 0.5), (72, 0.9), (73, 0.7), (75, 0.6)]);

  assert_eq!(told.len(), 1, "{told:?}");
  assert_eq!(told[0].sounds.iter().map(|sound| sound.score).collect::<Vec<_>>(), [0.9, 0.7, 0.6]);
}

#[test]
fn every_class_stands_in_its_place_under_no_code_or_a_known_one() {
  let known: BTreeSet<&str> = "shout laugh cry sigh sing hum whistle snore cough sneeze breath footsteps eat clap \
    crowd dog cat bird insect animal music wind thunder rain water fire vehicle motorcycle train aircraft engine door \
    knock dishes appliance typing writing alarm ring bell siren clock tool gunshot glass wood impact noise media other"
    .split_whitespace()
    .collect();
  let silent: Vec<usize> =
    TABLE.iter().filter(|class| class.code.is_empty()).map(|class| class.index).collect();

  assert_eq!(TABLE.len(), CLASSES);
  assert!(TABLE.iter().all(|class| class.code.is_empty() || known.contains(class.code.as_str())));
  // Speech and what stands under it, silence, sound effects and the feel of a place.
  assert_eq!(silent, [0, 1, 2, 3, 4, 5, 6, 7, 500, 504, 506, 507, 508, 509, 510, 511, 512]);
}
