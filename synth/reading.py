"""What the reader (`voice-reader.py`) works out without torch: how a line is cut into the bundles read at once and
where it breathes in, whose turn a block is, what of a reading is carried into the next, and where a line's sound
starts."""

import collections
import re
import textwrap
import unicodedata
from dataclasses import dataclass

import numpy as np

# The codec's rate and the samples one frame of it makes.
RATE = 44_100
HOP = 2048
# The frames a block is read in (0.51 s), and the frames before a block its decoding starts from.
BLOCK_FRAMES = 11
LEFT_FRAMES = 8
# About 10 s: what of a reading the next bundle carries on from.
CARRY_FRAMES = round(10 * RATE / HOP)
# How far from where the carried words are counted to start a pause is looked for: about a second.
CUT_REACH = round(RATE / HOP)
# The most characters read in one bundle.
MOST_BUNDLE = 600
# The most answers whose sentences are still carried on.
ANSWERS_KEPT = 4
# A sentence is breathed in before once this many characters have been said since the last breath.
BREATH_AFTER, BREATH_AFTER_LATIN = 20, 40
BREATH = "[inhale]"
SENTENCE_END = re.compile(r"(?<=[.?!…])\s+|\n+")
# The full stops that end no sentence, by the rule `src/script/sentences.rs` holds for a script: the marks that may open
# a word, the abbreviations a sentence always goes on after, those and the initials it may end on (`I` alone is the
# word), and the common first words of a sentence, one a full stop follows at once being an initial.
OPENING = "\"'“‘([{"
GOES_ON = re.compile(r"(?:Mr|Mrs|Ms|Dr|Prof|[Vv]s|[Ee]\.g|[Ii]\.e)\.")
MAY_END = re.compile(r"(?:Jr|Sr|St|[A-HJ-Z]|(?:[A-Z]\.)+[A-Z])\.")
OPENS = re.compile(r"""(?:
    A|After|And|Are|At|But|Can|Could|Did|Do|Does|He|Her|His|How|I|If|In|Is|It|
    Its|My|Now|On|Our|Please|Shall|She|Should|That|The|Their|Then|There|These|They|
    This|Those|Was|We|Were|What|When|Where|Which|Who|Why|Will|Would|Yes|You|Your
)(?:[^\w.]|$)""", re.VERBOSE)
# What the model reads as a tag or a control token, never as words: its brackets are taken out of a line.
MARKS = re.compile(r"\[|\]|<\||\|>")
# A line's sound starts at the first 10 ms louder than -45 dBFS, kept with 20 ms before it, and is held until 0.4 s of
# such windows have gathered.
WINDOW = RATE // 100
AUDIBLE_RMS = 10 ** (-45 / 20)
LEAD = 2 * WINDOW
HELD_WINDOWS = 40


def named(text: str, names: list) -> str:
    """The text with each name respelled as the voice says it, in the reading of the text's script: `{written, latin?,
    other?, address?}`. Only a whole word is taken, so no Latin letter or digit stands against it, and a name marked
    `address` only where punctuation or the text's ends set it off, since the same letters are a word elsewhere."""
    script = "latin" if latin(text) else "other"

    for name in names:
        said = name.get(script)

        if not said:
            continue

        word = rf"(?<![A-Za-z0-9]){re.escape(name['written'])}(?![A-Za-z0-9])"

        if name.get("address"):
            text = re.sub(rf"(^|[,.!?;:…]\s*){word}(?=\s*(?:[,.!?;:…]|$))", lambda found: found[1] + said, text)
        else:
            text = re.sub(word, lambda found: said, text)

    return text


def goes_on(said: str, gap: str, rest: str) -> bool:
    """Whether the words said so far end on an abbreviation or an initial that the rest carries on from, the gap between
    them holding no line break."""
    word = said.split()[-1].lstrip(OPENING) if said.strip() else ""
    rest = rest.lstrip(OPENING)

    return "\n" not in gap and bool(
        GOES_ON.fullmatch(word) or MAY_END.fullmatch(word) and latin(rest[:1]) and not OPENS.match(rest))


def whole_sentences(text: str) -> list[str]:
    """The text cut after its end marks and at its line breaks, but not after an abbreviation or an initial."""
    out, start = [], 0

    for end in SENTENCE_END.finditer(text):
        if not goes_on(text[start:end.start()], end[0], text[end.end():]):
            out.append(text[start:end.start()].strip())
            start = end.end()

    return [sentence for sentence in [*out, text[start:].strip()] if sentence]


def sentences(text: str, names: list = []) -> list[str]:
    """The line's sentences as they are read, names respelled, one longer than a bundle cut at its spaces."""
    return [part
            for sentence in whole_sentences(MARKS.sub("", text))
            for part in textwrap.wrap(named(sentence, names), MOST_BUNDLE, break_on_hyphens=False)]


def bundles(text: str, names: list = []) -> list[list[str]]:
    """The line's sentences in runs of whole sentences, each run `MOST_BUNDLE` characters at most once joined."""
    runs: list[list[str]] = []
    length = 0

    for sentence in sentences(text, names):
        if runs and length + 1 + len(sentence) <= MOST_BUNDLE:
            runs[-1].append(sentence)
            length += 1 + len(sentence)
        else:
            runs.append([sentence])
            length = len(sentence)

    return runs


def latin(text: str) -> bool:
    """Whether most of the text's letters are Latin ones."""
    letters = [char for char in text if char.isalpha()]

    return 2 * sum(unicodedata.name(char, "").startswith("LATIN") for char in letters) > len(letters)


def breathed(said: list[str], since: int) -> tuple[list[str], int]:
    """The sentences with a breath in before each that enough has been said ahead of, `since` being the characters
    said since the last breath; answers them and that count after them."""
    out = []

    for sentence in said:
        if since >= (BREATH_AFTER_LATIN if latin(sentence) else BREATH_AFTER):
            out.append(f"{BREATH} {sentence}")
            since = 0
        else:
            out.append(sentence)

        since += len(sentence)

    return out, since


def likely_frames(text: str) -> int:
    """About the most frames the text is read in."""
    return (2 if latin(text) else 4) * len(text) + 20


def most_frames(text: str) -> int:
    """The frames past which a reading of the text has run away and is ended."""
    return 3 * likely_frames(text) + 100


def first_difference(held: np.ndarray, asked: np.ndarray) -> int:
    """The first position at which two conversations' tokens (rows of codebooks, one column a position) differ, or the
    shorter one's length."""
    length = min(held.shape[1], asked.shape[1])
    differs = np.flatnonzero((held[:, :length] != asked[:, :length]).any(axis=0))

    return int(differs[0]) if differs.size else length


def carried(said: list[str], levels: np.ndarray) -> tuple[list[str], int]:
    """The end of a reading to carry on from, about `CARRY_FRAMES` of it: its last sentences and the frame their sound
    starts at. `levels` is each frame's loudness. The words are counted to the frames by their share of the characters,
    and the cut falls on the quietest frame near there; the last sentence is carried however long."""
    if len(levels) <= CARRY_FRAMES:
        return said, 0

    total = sum(len(sentence) for sentence in said)
    first = len(said) - 1

    while first > 0 and sum(len(one) for one in said[first - 1:]) * len(levels) <= CARRY_FRAMES * total:
        first -= 1

    if first == 0:
        return said, 0

    counted = len(levels) - round(sum(len(one) for one in said[first:]) * len(levels) / total)
    low, high = max(0, counted - CUT_REACH), min(len(levels), counted + CUT_REACH + 1)

    return said[first:], low + int(np.argmin(levels[low:high]))


class Answers:
    """What is carried on of each of the last `ANSWERS_KEPT` answers, by the name its sentences give."""

    def __init__(self) -> None:
        self.kept: collections.OrderedDict = collections.OrderedDict()

    def of(self, name: str, new):
        """What is carried of the answer `name`, made by `new` where none is; it becomes the latest."""
        if name not in self.kept:
            self.kept[name] = new()

        self.kept.move_to_end(name)

        while len(self.kept) > ANSWERS_KEPT:
            self.kept.popitem(last=False)

        return self.kept[name]

    def clear(self) -> None:
        self.kept.clear()


@dataclass
class Standing:
    """How a line in hand stands: the answer it belongs to, the seconds of sound made for it and when its first went
    out, None while none has."""

    answer: str | None
    made_s: float = 0.0
    first_at: float | None = None


def whose_turn(lines: list[Standing], now: float) -> int | None:
    """Which of the lines in hand, listed as they came, the next block is read for. Only the earliest line of an answer
    can be read, since each carries on from the one before. A line that has made no sound goes first, and then the one
    with the least sound made ahead of what has had time to play."""
    answers: set[str] = set()
    best, least = None, None

    for at, line in enumerate(lines):
        if line.answer is not None:
            if line.answer in answers:
                continue

            answers.add(line.answer)

        if line.first_at is None:
            return at

        ahead = line.made_s - (now - line.first_at)

        if least is None or ahead < least:
            best, least = at, ahead

    return best


class Opening:
    """The start of a line's sound: the silence before it cut, and what follows held until enough of it can be heard
    that playing it does not run dry."""

    def __init__(self) -> None:
        self.held = np.zeros(0, dtype=np.float32)
        self.open = False

    def take(self, audio: np.ndarray) -> np.ndarray:
        """What of the sound so far may be sent on, empty while it is held."""
        if self.open:
            return audio

        self.held = np.concatenate((self.held, audio))
        audible = self._audible()

        if audible.size == 0:
            self.held = self.held[max(0, len(self.held) // WINDOW * WINDOW - LEAD):]

            return np.zeros(0, dtype=np.float32)

        self.held = self.held[max(0, int(audible[0]) * WINDOW - LEAD):]

        if audible.size < HELD_WINDOWS:
            return np.zeros(0, dtype=np.float32)

        self.open = True
        out, self.held = self.held, np.zeros(0, dtype=np.float32)

        return out

    def rest(self) -> np.ndarray:
        """What is still held at the line's end: all of it where any of it can be heard."""
        out, self.held = self.held, np.zeros(0, dtype=np.float32)

        return out if self.open or self._audible(out).size else np.zeros(0, dtype=np.float32)

    def _audible(self, sound: np.ndarray | None = None) -> np.ndarray:
        sound = self.held if sound is None else sound
        windows = sound[:len(sound) // WINDOW * WINDOW].reshape(-1, WINDOW)

        return np.flatnonzero(np.sqrt(np.mean(windows.astype(np.float64) ** 2, axis=1)) > AUDIBLE_RMS)
