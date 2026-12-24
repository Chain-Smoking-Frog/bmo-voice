//! A script cut into its sentences (docs/boundary-api.md, 「Script readings」).

use bmo_voice::script::sentences::sentences_of;

#[test]
fn the_full_stop_of_an_abbreviation_or_an_initial_ends_no_sentence() {
  for script in [
    "Ask Dr. Tester today.",
    "A. B. Tester and A.B. Tester met.",
    "Bring fruit, e.g. apples.",
  ] {
    assert_eq!(sentences_of(script), [script]);
  }
}

#[test]
fn a_real_sentence_end_after_an_abbreviation_or_a_letter_still_cuts() {
  assert_eq!(sentences_of("He met Tester Jr. Then he left."), ["He met Tester Jr.", "Then he left."]);
  assert_eq!(sentences_of("So do I. Tester left."), ["So do I.", "Tester left."]);
  assert_eq!(sentences_of("Plan B. 3 testers came."), ["Plan B.", "3 testers came."]);
  assert_eq!(sentences_of("Ask Mr.\nTester is here."), ["Ask Mr.", "Tester is here."]);
}
