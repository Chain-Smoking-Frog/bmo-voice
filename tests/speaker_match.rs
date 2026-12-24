//! Who a speaker is judged to be (`src/speech/speaker.rs`), from synthetic embeddings: a registered person only
//! above the threshold and ahead of the next one, else an unknown voice numbered within its talk and forgotten with it.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bmo_voice::policy::POLICY;
use bmo_voice::speech::speaker::{
  Enrolled, Judged, Named, Rules, Said, Speakers, Tracked, Unlearnable, Who, long_enough, unit,
};

const RULES: Rules = Rules {
  threshold: 0.8,
  talk_threshold: 0.6,
  margin: 0.05,
  forget: Duration::from_secs(30 * 60),
  utterances_most: 3,
  expected_threshold: 0.5,
  expected_margin: 0.1,
  settle_seconds: 3.0,
  sure_threshold: 0.6,
};

/// A unit vector in the plane of the first two axes at `degrees` from the first, so that two of them score the
/// cosine of the angle between them.
fn at(degrees: f32) -> Vec<f32> {
  let angle = degrees.to_radians();

  vec![angle.cos(), angle.sin(), 0.0, 0.0]
}

/// A unit vector on the third axis, a voice nothing else resembles.
fn elsewhere() -> Vec<f32> {
  vec![0.0, 0.0, 1.0, 0.0]
}

fn person(key: &str, print: Vec<f32>) -> Enrolled {
  Enrolled {
    key: key.to_owned(),
    print,
  }
}

fn judge(speakers: &Speakers, talk: &str, enrolled: &[Enrolled], heard: &[f32], now: Instant) -> Judged {
  speakers.judge(talk, enrolled, heard, 2.0, RULES, now)
}

#[test]
fn a_score_over_the_threshold_and_the_margin_is_that_person() {
  let enrolled = [person("7", at(0.0)), person("9", at(90.0))];
  let judged = judge(&Speakers::default(), "talk", &enrolled, &at(10.0), Instant::now());

  assert_eq!(judged.who, Who::Known("7".to_owned()));
  assert!((judged.score.expect("a score") - 10.0_f32.to_radians().cos()).abs() < 1e-6);
  assert_eq!(judged.voices, 1);
}

#[test]
fn a_score_under_the_threshold_is_an_unknown_voice_however_far_ahead() {
  // 45 degrees scores 0.71 against the only person, and nobody stands second.
  let enrolled = [person("7", at(0.0))];
  let judged = judge(&Speakers::default(), "talk", &enrolled, &at(45.0), Instant::now());

  assert_eq!(judged.who, Who::Unknown(1));
  assert!(judged.score.expect("a score") < RULES.threshold);
}

#[test]
fn a_gap_to_the_next_person_under_the_margin_is_an_unknown_voice() {
  // Both people score above the threshold, 0.985 and 0.966, a gap of 0.019.
  let enrolled = [person("7", at(0.0)), person("9", at(30.0))];
  let judged = judge(&Speakers::default(), "talk", &enrolled, &at(10.0), Instant::now());

  assert_eq!(judged.who, Who::Unknown(1));
  assert!(judged.score.expect("a score") > RULES.threshold);
}

#[test]
fn nobody_registered_leaves_every_voice_unknown_with_no_score() {
  let judged = judge(&Speakers::default(), "talk", &[], &at(0.0), Instant::now());

  assert_eq!(
    judged,
    Judged {
      who: Who::Unknown(1),
      score: None,
      voices: 1,
      utterance: judged.utterance,
      sure: false
    }
  );
}

#[test]
fn an_unknown_voice_keeps_its_number_in_a_talk_and_a_new_one_gets_the_next() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0))];
  let first = judge(&speakers, "talk", &enrolled, &at(90.0), now);
  let again = judge(&speakers, "talk", &enrolled, &at(100.0), now);
  let other = judge(&speakers, "talk", &enrolled, &elsewhere(), now);
  let first_again = judge(&speakers, "talk", &enrolled, &at(95.0), now);

  assert_eq!(first.who, Who::Unknown(1));
  assert_eq!(again.who, Who::Unknown(1));
  assert_eq!(other.who, Who::Unknown(2));
  assert_eq!(first_again.who, Who::Unknown(1));
  assert_eq!((first.voices, again.voices, other.voices, first_again.voices), (1, 1, 2, 2));
}

#[test]
fn the_voices_of_a_talk_count_the_registered_people_heard_and_the_unknown_ones() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0)), person("9", at(90.0))];

  assert_eq!(judge(&speakers, "talk", &enrolled, &at(5.0), now).voices, 1);
  assert_eq!(judge(&speakers, "talk", &enrolled, &at(3.0), now).voices, 1);
  assert_eq!(judge(&speakers, "talk", &enrolled, &elsewhere(), now).voices, 2);
  assert_eq!(judge(&speakers, "talk", &enrolled, &at(85.0), now).voices, 3);
}

#[test]
fn utterances_about_seven_tenths_apart_are_the_same_unknown_voice() {
  // 45 degrees scores about 0.71, under the registration threshold but over the talk one.
  let speakers = Speakers::default();
  let now = Instant::now();

  assert_eq!(judge(&speakers, "talk", &[], &at(0.0), now).who, Who::Unknown(1));
  assert_eq!(judge(&speakers, "talk", &[], &at(45.0), now).who, Who::Unknown(1));
}

#[test]
fn an_utterance_about_half_apart_starts_a_new_unknown_voice() {
  // 60 degrees scores 0.5, under the talk threshold.
  let speakers = Speakers::default();
  let now = Instant::now();

  assert_eq!(judge(&speakers, "talk", &[], &at(0.0), now).who, Who::Unknown(1));
  assert_eq!(judge(&speakers, "talk", &[], &at(60.0), now).who, Who::Unknown(2));
}

#[test]
fn an_utterance_about_half_from_a_bound_voice_starts_a_new_unknown_voice() {
  // 60 degrees scores 0.5 against the voice bound to "7", under the talk threshold.
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0))];

  assert_eq!(judge(&speakers, "talk", &enrolled, &at(0.0), now).who, Who::Known("7".to_owned()));
  let second = judge(&speakers, "talk", &enrolled, &at(60.0), now);

  assert_eq!((second.who, second.voices), (Who::Unknown(1), 2));
}

#[test]
fn an_utterance_about_half_from_a_bound_voice_is_not_learned_as_that_persons() {
  // 60 degrees scores 0.5 against the voice bound to "7", so it is "9"'s and "7" cannot learn it.
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0)), person("9", at(60.0))];

  assert_eq!(judge(&speakers, "talk", &enrolled, &at(0.0), now).who, Who::Known("7".to_owned()));
  let second = judge(&speakers, "talk", &enrolled, &at(60.0), now);

  assert_eq!((second.who, second.voices), (Who::Known("9".to_owned()), 2));
  assert_eq!(
    speakers.learnable("talk", "7", &numbers(&[second.utterance]), RULES, now),
    Err(Unlearnable::Others(second.utterance))
  );
}

#[test]
fn talks_do_not_share_their_unknown_voices() {
  let speakers = Speakers::default();
  let now = Instant::now();

  assert_eq!(judge(&speakers, "one", &[], &at(0.0), now).who, Who::Unknown(1));
  assert_eq!(judge(&speakers, "one", &[], &elsewhere(), now).who, Who::Unknown(2));
  assert_eq!(judge(&speakers, "two", &[], &elsewhere(), now).who, Who::Unknown(1));
}

#[test]
fn a_talk_nobody_spoke_in_is_forgotten_and_its_numbers_start_again() {
  let speakers = Speakers::default();
  let start = Instant::now();

  judge(&speakers, "talk", &[], &at(0.0), start);

  let quiet = start + RULES.forget - Duration::from_secs(1);

  assert_eq!(judge(&speakers, "talk", &[], &elsewhere(), quiet).who, Who::Unknown(2));
  // The second sound renewed the talk, so a span after the first sound alone has not ended it.
  assert_eq!(
    judge(&speakers, "talk", &[], &at(0.0), start + RULES.forget + Duration::from_secs(1)).who,
    Who::Unknown(1)
  );

  let gone = start + RULES.forget * 3;

  assert_eq!(judge(&speakers, "talk", &[], &elsewhere(), gone).who, Who::Unknown(1));
}

fn numbers(of: &[u64]) -> BTreeSet<u64> {
  of.iter().copied().collect()
}

#[test]
fn a_voice_judged_a_person_stays_theirs_for_the_rest_of_the_talk() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0))];
  let below = judge(&speakers, "talk", &enrolled, &at(50.0), now);
  let over = judge(&speakers, "talk", &enrolled, &at(25.0), now);
  let after = judge(&speakers, "talk", &enrolled, &at(50.0), now);

  assert_eq!(below.who, Who::Unknown(1));
  assert_eq!((over.who, over.voices), (Who::Known("7".to_owned()), 1));
  // 50 degrees from the print scores under the threshold, and the voice it joins is that person's.
  assert_eq!(after.who, Who::Known("7".to_owned()));
  assert!(after.score.expect("a score") < RULES.threshold);
  assert_eq!([over.utterance, after.utterance], [below.utterance + 1, below.utterance + 2]);
  assert_eq!(judge(&speakers, "talk", &enrolled, &elsewhere(), now).who, Who::Unknown(2));
}

#[test]
fn a_learned_voice_is_answered_by_its_key_and_learned_once() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let first = judge(&speakers, "talk", &[], &at(0.0), now).utterance;
  let second = judge(&speakers, "talk", &[], &at(20.0), now).utterance;
  let addition = speakers.learnable("talk", "7", &numbers(&[first, second]), RULES, now).expect("kept");

  assert_eq!((addition.count, addition.seconds), (2, 4.0));
  assert!((addition.sum[0] - (1.0 + 20.0_f32.to_radians().cos())).abs() < 1e-6);

  speakers.learned("talk", "7", &numbers(&[first, second]), now);

  assert_eq!(judge(&speakers, "talk", &[], &at(10.0), now).who, Who::Known("7".to_owned()));
  assert_eq!(speakers.learnable("talk", "7", &numbers(&[first]), RULES, now).expect("kept").count, 0);
  assert_eq!(
    speakers.learnable("talk", "9", &numbers(&[first]), RULES, now),
    Err(Unlearnable::Others(first))
  );
  // A number once given to an unknown voice is not given again.
  assert_eq!(judge(&speakers, "talk", &[], &elsewhere(), now).who, Who::Unknown(2));
}

#[test]
fn an_utterance_a_talk_no_longer_keeps_cannot_be_learned() {
  let speakers = Speakers::default();
  let start = Instant::now();
  let made: Vec<u64> = (0..4).map(|_| judge(&speakers, "talk", &[], &at(0.0), start).utterance).collect();
  let learnable = |talk: &str, number: u64, now: Instant| {
    speakers
      .learnable(talk, "7", &numbers(&[number]), RULES, now)
      .map(|addition| addition.count)
  };

  assert_eq!(learnable("talk", made[0], start), Err(Unlearnable::Gone(made[0])));
  assert_eq!(learnable("talk", made[1], start), Ok(1));
  assert_eq!(learnable("another", made[1], start), Err(Unlearnable::Gone(made[1])));
  assert_eq!(learnable("talk", made[1], start + RULES.forget), Err(Unlearnable::Gone(made[1])));
  // A talk begun again under the same name, or after a restart, gives no number the forgotten one gave.
  assert!(judge(&speakers, "talk", &[], &at(0.0), start + RULES.forget).utterance > made[3]);
  let before = SystemTime::now().duration_since(UNIX_EPOCH).expect("a clock").as_millis() as u64;
  assert!(judge(&Speakers::default(), "talk", &[], &at(0.0), start).utterance >= before * 1000);
}

#[test]
fn an_embedding_is_made_a_unit_vector() {
  let made = unit(vec![3.0, 4.0]);

  assert!((made[0] - 0.6).abs() < 1e-6 && (made[1] - 0.8).abs() < 1e-6);
  assert_eq!(unit(vec![0.0, 0.0]), vec![0.0, 0.0]);
}

#[test]
fn a_sound_is_long_enough_from_the_policys_minimum() {
  let minimum = POLICY.speakers.min_seconds;

  assert!(long_enough((minimum * 16_000.0) as usize, minimum));
  assert!(!long_enough((minimum * 16_000.0) as usize - 1, minimum));
}

#[test]
fn a_model_that_is_not_installed_is_said_so() {
  let said = tokio::runtime::Builder::new_current_thread().build().expect("a runtime").block_on(
    Speakers::default().embed(PathBuf::from("/nonexistent/speaker-model.onnx"), vec![0.0; 16_000]),
  );

  assert!(said.expect_err("no model").contains("not installed"));
}

const VOICE: Tracked = Tracked {
  tracker: 1,
  number: 1,
};

fn said<'a>(enrolled: &'a [Enrolled], expected: &'a [String], print: &'a [f32], seconds: f64) -> Said<'a> {
  Said {
    enrolled,
    expected,
    print: Some(print),
    seconds,
  }
}

#[test]
fn an_expected_voice_is_named_once_enough_of_it_is_gathered() {
  let speakers = Speakers::default();
  let now = Instant::now();
  // 55 degrees scores 0.57: under the registration threshold, over the expected one.
  let enrolled = [person("7", at(0.0))];
  let expected = ["7".to_owned()];
  let name =
    |seconds| speakers.name("talk", VOICE, said(&enrolled, &expected, &at(55.0), seconds), RULES, now);
  let first = name(2.0);

  assert_eq!(
    (first.key.as_deref(), first.unknown, first.settled, first.sure),
    (None, Some(1), false, false)
  );

  // Named, though one part's 0.57 is not sure enough to be learned.
  let second = name(1.0);

  assert_eq!(
    (second.key.as_deref(), second.unknown, second.settled, second.sure),
    (Some("7"), None, true, false)
  );
  assert_eq!(second.voices, 1);
  assert!(second.utterance > first.utterance);
}

#[test]
fn nobody_outside_the_expected_is_named_under_the_registration_threshold() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0))];
  let other = ["9".to_owned()];
  let named = speakers.name("talk", VOICE, said(&enrolled, &other, &at(55.0), 4.0), RULES, now);

  assert_eq!((named.key, named.unknown, named.settled, named.sure), (None, Some(1), true, false));

  // Nor the expected one where someone else scores nearly as well.
  let enrolled = [person("7", at(0.0)), person("9", at(105.0))];
  let expected = ["7".to_owned()];
  let named = speakers.name("near", VOICE, said(&enrolled, &expected, &at(52.0), 4.0), RULES, now);

  assert_eq!(named.key, None);
}

#[test]
fn a_part_is_sure_from_its_own_score_against_the_person_it_is_named() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0))];
  let printed = speakers.name("talk", VOICE, said(&enrolled, &[], &at(20.0), 1.0), RULES, now);
  let near = speakers.name("talk", VOICE, said(&enrolled, &[], &at(50.0), 1.0), RULES, now);
  let far = speakers.name("talk", VOICE, said(&enrolled, &[], &at(70.0), 1.0), RULES, now);

  assert_eq!([&printed.key, &near.key, &far.key], [&Some("7".to_owned()); 3]);
  assert_eq!([printed.sure, near.sure, far.sure], [true, true, false]);
}

#[test]
fn a_guess_writes_nothing_down_and_an_unheard_number_takes_no_unknown_one() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let guess: Named = speakers.guess("talk", VOICE, said(&[], &[], &at(0.0), 5.0), RULES, now);

  assert_eq!((guess.unknown, guess.utterance, guess.voices), (None, None, 0));

  // The first part that is kept takes the first number, whatever its tracker's number.
  let third = Tracked { number: 3, ..VOICE };
  let named = speakers.name("talk", third, said(&[], &[], &elsewhere(), 1.0), RULES, now);

  assert_eq!((named.unknown, named.voices), (Some(1), 1));
}

#[test]
fn a_new_trackers_numbers_are_not_the_voices_of_the_one_before() {
  let speakers = Speakers::default();
  let now = Instant::now();
  let enrolled = [person("7", at(0.0))];

  speakers.name("talk", VOICE, said(&enrolled, &[], &at(0.0), 4.0), RULES, now);

  let again = Tracked {
    tracker: 2,
    ..VOICE
  };
  let stranger = speakers.name("talk", again, said(&enrolled, &[], &elsewhere(), 4.0), RULES, now);

  assert_eq!((stranger.key, stranger.unknown), (None, Some(1)));
}
