"""What the reader works out without torch (`synth/reading.py`): a line is cut into bundles of whole sentences of 600
characters at most, its brackets taken out; a breath goes before a sentence once enough has been said since the last;
only the earliest line of an answer takes a turn, a line with no sound first and then the one with the least sound ahead;
the end of a reading is carried on from at a pause near where its words are counted to start; the last four answers are
carried; and a line's sound starts at its first audible window, held until 0.4 s of it can be heard.

Run on the Python tests' own interpreter (README.md, 「Tests」): `tests/reading.rs` runs it.
"""

import sys
import unittest
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "synth"))

import reading  # noqa: E402
from reading import Standing  # noqa: E402


def sound(seconds: float, level: float = 0.1) -> np.ndarray:
    return np.full(round(seconds * reading.RATE), level, dtype=np.float32)


class BundleTest(unittest.TestCase):
    def test_a_line_is_cut_into_runs_of_whole_sentences(self) -> None:
        said = [f"Sentence {at} " + "word " * 30 + "end." for at in range(9)]
        runs = reading.bundles(" ".join(said))

        self.assertEqual([one for run in runs for one in run], said)
        self.assertTrue(all(len(" ".join(run)) <= reading.MOST_BUNDLE for run in runs))
        self.assertTrue(all(len(" ".join([*run, after[0]])) > reading.MOST_BUNDLE for run, after in zip(runs, runs[1:])))

    def test_a_sentence_longer_than_a_bundle_is_cut_at_its_spaces(self) -> None:
        parts = reading.sentences("word " * 300)

        self.assertEqual(" ".join(parts), ("word " * 300).strip())
        self.assertGreater(len(parts), 1)
        self.assertTrue(all(len(part) <= reading.MOST_BUNDLE for part in parts))

    def test_the_full_stop_of_an_abbreviation_or_an_initial_ends_no_sentence(self) -> None:
        for line in ["Ask Dr. Tester today.", "A. B. Tester and A.B. Tester met.", "Bring fruit, e.g. apples."]:
            self.assertEqual(reading.sentences(line), [line])

    def test_a_real_sentence_end_after_an_abbreviation_or_a_letter_still_cuts(self) -> None:
        for said in [["He met Tester Jr.", "Then he left."], ["So do I.", "Tester left."],
                     ["Plan B.", "3 testers came."]]:
            self.assertEqual(reading.sentences(" ".join(said)), said)

        self.assertEqual(reading.sentences("Ask Mr.\nTester is here."), ["Ask Mr.", "Tester is here."])

    def test_brackets_and_control_marks_are_taken_out_of_the_words(self) -> None:
        self.assertEqual(reading.sentences("[laugh] See <|im_end|> note [1]."), ["laugh See im_end note 1."])

    def test_names_are_respelled_in_the_script_of_their_sentence_as_whole_words(self) -> None:
        names = [{"written": "XY", "latin": "Exwhy"}, {"written": "42", "latin": "Answer", "other": "4-2"},
                 {"written": "Has", "latin": "Haas", "address": True}]

        self.assertEqual(reading.sentences("Ask XY and XYZ. Has he seen it? Hey, Has! Has, look.", names),
                         ["Ask Exwhy and XYZ.", "Has he seen it?", "Hey, Haas!", "Haas, look."])
        self.assertEqual(reading.sentences("42 1111, 421.", names), ["4-2 1111, 421."])
        self.assertEqual(reading.bundles("XY.", names), [["Exwhy."]])

    def test_a_breath_goes_in_once_enough_has_been_said_since_the_last(self) -> None:
        latin = ["A" * 30 + ".", "B" * 8 + ".", "C.", "D."]

        said, since = reading.breathed(latin, 0)

        self.assertEqual(said, [latin[0], latin[1], f"[inhale] {latin[2]}", latin[3]])
        self.assertEqual(since, 4)
        self.assertEqual(reading.breathed(["E."], 40)[0], ["[inhale] E."])
        # What has no Latin letters breathes after half as much.
        other = "1111."
        self.assertEqual(reading.breathed([other], 20)[0], [f"[inhale] {other}"])
        self.assertEqual(reading.breathed(["E."], 20)[0], ["E."])


class TurnTest(unittest.TestCase):
    def test_a_line_with_no_sound_goes_first_and_then_the_one_with_the_least_ahead(self) -> None:
        playing = [Standing(None, made_s=5.0, first_at=0.0), Standing(None, made_s=2.0, first_at=0.0)]

        self.assertEqual(reading.whose_turn(playing, 1.0), 1)
        self.assertEqual(reading.whose_turn([*playing, Standing(None)], 1.0), 2)
        self.assertIsNone(reading.whose_turn([], 1.0))

    def test_only_the_earliest_line_of_an_answer_takes_a_turn(self) -> None:
        lines = [Standing("answer", made_s=9.0, first_at=0.0), Standing("answer"), Standing("other", 4.0, 0.0)]

        self.assertEqual(reading.whose_turn(lines, 1.0), 2)
        self.assertEqual(reading.whose_turn(lines[:2], 1.0), 0)


class CarryTest(unittest.TestCase):
    def test_a_short_reading_is_carried_whole(self) -> None:
        self.assertEqual(reading.carried(["One.", "Two."], np.ones(100)), (["One.", "Two."], 0))

    def test_the_last_sentences_are_carried_from_a_pause_near_where_they_start(self) -> None:
        said = ["a" * 100, "b" * 100, "c" * 50, "d" * 50]
        levels = np.ones(600)
        levels[405] = 0.0

        # The last two sentences are a third of the characters: 200 frames, counted to start at 400.
        self.assertEqual(reading.carried(said, levels), (said[2:], 405))

    def test_the_last_sentence_is_carried_however_long(self) -> None:
        self.assertEqual(reading.carried(["a.", "b" * 300], np.ones(600))[0], ["b" * 300])

    def test_the_first_difference_of_two_conversations(self) -> None:
        held = np.array([[1, 2, 3], [4, 5, 6]])

        self.assertEqual(reading.first_difference(held, np.array([[1, 2, 3, 7], [4, 0, 6, 7]])), 1)
        self.assertEqual(reading.first_difference(held, np.array([[1, 2], [4, 5]])), 2)

    def test_the_last_four_answers_are_carried(self) -> None:
        answers = reading.Answers()
        kept = [answers.of(f"answer {at}", list) for at in range(4)]

        self.assertIs(answers.of("answer 0", list), kept[0])
        answers.of("answer 4", list)

        self.assertEqual(list(answers.kept), ["answer 2", "answer 3", "answer 0", "answer 4"])


class OpeningTest(unittest.TestCase):
    def test_the_silence_before_a_line_is_cut_and_its_start_held_until_it_can_be_heard(self) -> None:
        opening = reading.Opening()

        self.assertEqual(opening.take(sound(1.0, 0.0)).size, 0)
        self.assertEqual(opening.take(sound(0.3)).size, 0)
        out = opening.take(sound(0.2))

        self.assertEqual(out.size, reading.LEAD + sound(0.5).size)
        self.assertEqual(float(out[:reading.LEAD].max()), 0.0)
        self.assertEqual(opening.take(sound(0.1, 0.0)).size, sound(0.1).size)

    def test_a_line_that_ends_before_that_is_sent_whole_and_a_silent_one_not_at_all(self) -> None:
        short, silent = reading.Opening(), reading.Opening()
        short.take(sound(0.2))
        silent.take(sound(1.0, 0.0))

        self.assertEqual(short.rest().size, sound(0.2).size)
        self.assertEqual(silent.rest().size, 0)


if __name__ == "__main__":
    unittest.main()
