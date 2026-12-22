//! The names of the voice name table found where a line spells them, whole and whatever their case
//! (docs/voice-plan.md, 「How names are said」).

use bmo_voice::script::reading::places;

#[test]
fn every_place_a_spelling_stands_is_found_as_the_table_keys_it() {
  assert_eq!(
    places("GPT-4를, OpenAI에서 봤어요", ["OpenAI", "GPT-4"])
      .into_iter()
      .map(|found| found.spelling)
      .collect::<Vec<_>>(),
    vec!["GPT-4", "OpenAI"],
    "the longer spelling is taken whole before the shorter one it holds, in the order they stand in the line"
  );
}
