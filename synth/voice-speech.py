#!/usr/bin/env python
"""The speech server: a speech API in the shape of OpenAI's whose one speaking model, `supertonic-rvc`, has Supertonic
read a line and an installed RVC v2 voice give it its timbre, each piece brought to one loudness, and which
hears a spoken utterance with Qwen3-ASR
(docs/voice-plan.md, 「The speech server」).

Every request carries the server's bearer token:

- `POST /v1/audio/speech` `{model, voice, input, response_format?}`: the line as one unbroken OGG/Opus stream at
  48 kHz, or, as `pcm`, mono 16-bit little-endian samples at 24 kHz, chunked, each piece on its way as soon as it is
  made; the answer's `Speech-Timing` header carries the first piece's stage times and device as JSON;
- `POST /v1/audio/transcriptions?language=<code>&prefix=<text>&names=<name,...>`: a WAV body answered as
  `{text, seconds, timings}`, the text empty where the sound holds nothing to hear; a `prefix`, taken with a
  `language` alone, is what was heard of the sound's start, which the text goes on from; `names`, taken with a
  `language` alone, are names to listen for in a sound of up to 3 s, written only where the sound bears them;
- `GET /v1/models`: the model;
- `GET /v1/voices`: the installed voices' names;
- `GET` and `POST /v1/card` `{use}`: whether the card may be used, read and set; a ban is answered once the card
  stands empty.

The models stand up once when the server starts and stay: Supertonic on the processor, the Applio converter's
processor copy, and the hearing model's processor copy beside its card copy in host memory. While the node's card turn is held (`synth/card_turn.py`) a card copy of the converter and Supertonic's
card sessions stand on it: a piece is read and converted on the card where they stand ready and on the processor
otherwise, a conversion alone waiting for a held card's weights to get there, and a step the card runs out of memory over is done on the processor for that
piece alone. A card let go keeps the converter's and the hearing model's card copies in host memory. An utterance is heard on
the card where the hearing model's copy stands there and on the processor otherwise. One piece is made at a time: the lines in
hand are served in turn and a new line's first piece first, so a line's first sound waits on its own first piece.

A voice with a `[reading]` table is spoken by the reader (`voice-reader.py`, run through `narrator.py`), which the
server puts on the card with its turn and takes off with it; each line is then one stream as the reader makes it. While
the reader does not stand ready, a `pcm` line is spoken as above at once, and an `opus` line waits up to 120 s for it
first; a line whose reader fails before its first sound is spoken as above too.

The first bytes wait until the whole line has been read through, so an unsayable line is a `400 unsayable-input` and
never a stream cut short; a failure after the first byte leaves the stream unterminated, as a caller that goes away
does, and the line's whole time goes to the journal.

A voice is a folder under `--voices` holding `voice.toml`, `model.pth` and `model.index`, read at every request, so
a voice put there or replaced is spoken in from the next line on. Its `voice.toml` may also hold a `[reading]` table,
beside which `reference.wav` stands (and `lora.pt` where the voice has an adapter), and an `[effect]` table.

usage: <applio>/.venv/bin/python voice-speech.py --voices <dir> --applio <dir> --token-file <file>
           --listen <address> --port <port> [--gpu-lock ~/.gpu.lock]
           [--reader <fish-speech> --weights <dir> --compiled <dir>]
"""

import argparse
import copy
import gc
import hmac
import io
import json
import os
import re
import select
import socket
import sys
import tempfile
import textwrap
import threading
import time
import tomllib
import urllib.parse
from dataclasses import asdict, dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import numpy as np
import soundfile as sf
import soxr

from card_turn import CardTurn
from intonation import widened
from effect import Speaker
from level import Leveller, levelled
from narrator import Narrator

MODEL = "supertonic-rvc"
# The rate every line is answered at: OGG/Opus takes no 40 kHz, which many RVC voices are made at.
RATE = 48_000
# The rate of the bare samples a line is answered in where `pcm` is asked.
PCM_RATE = 24_000
# The rate the hearing model hears at.
HEAR_RATE = 16_000
# A sound none of whose 30 ms frames is louder than this (-55 dBFS) is heard as nothing, since a speech model may make
# up words for silence.
SILENT_RMS = 10 ** (-55 / 20)
# The most tokens a hearing may write: a base, and so many for each second of its sound.
HEAR_TOKENS_BASE = 64
HEAR_TOKENS_PER_SECOND = 8
# The tokens at a prefix's end that are heard again, since the sound that came after may change them.
PREFIX_HEARD_AGAIN = 5
# The most the log probability of an answer that brings in a listened-for name may fall short of the answer made
# without them; less for an answer of names alone, which a sound that holds no words is apt to draw.
NAMED_SHORT = 15.0
NAMES_ALONE_SHORT = 9.0
# The longest sound names are listened for in: the answer made with them costs a longer one too much time.
NAMED_SECONDS = 3
# A spoken utterance's WAV is bounded before it is read: five minutes at `HEAR_RATE`, 16 bit, mono.
MOST_SOUND = 10 * 1024 * 1024
# Where a line is cut into sentences, which are then joined into the pieces it is made in.
SENTENCE_END = re.compile(r"(?<=[.?!…])\s+|\n+")
PIECE_PAUSE = 0.25
# Supertonic ends every read on an abruptly cut syllable, so sentences are read together up to this. Past it Supertonic
# splits a Korean text itself and puts a pause of its own there, so a longer sentence is cut at its spaces first.
LONGEST_PIECE = 120
# The first piece is kept to this, a longer first sentence cut at its last comma within it, so the first sound waits on
# a short piece alone.
FIRST_PIECE = 60
# What a converted piece's silent start and end are cut at: this far below that piece's own peak.
TRIM_BELOW_PEAK_DB = 40
# A body is read whole into memory, so it is bounded before it is read.
MOST_BODY = 1024 * 1024
FIELDS = {"model", "voice", "input", "response_format", "passage"}
MOST_PASSAGE = 64
CARD_FIELDS = {"use"}
# The reading speeds Supertonic takes, and its own where a voice names none.
SLOWEST_SPEED, FASTEST_SPEED, USUAL_SPEED = 0.7, 2.0, 1.05
# The most a voice may widen the pitch movement of its reads by.
MOST_INTONATION = 3.0
# The clip a reading voice reads after.
REFERENCE_CLIP = "reference.wav"
# The numbers of a voice's `[reading]` and `[effect]` tables with the least and most each takes; the sampling bounds
# are fish-speech's own request schema's.
READING_NUMBERS = {"temperature": (0.1, 1.0), "top_p": (0.1, 1.0), "gain_db": (-24.0, 24.0)}
EFFECT_NUMBERS = {"delay_ms": (0.0, 500.0), "gain_db": (-24.0, 24.0), "low_db": (-90.0, 0.0),
                  "high_db": (-90.0, 0.0), "hold_ms": (0.0, 500.0)}
# Supertonic reads on four threads on the node's processor, where it was measured as fast as any setting.
SUPERTONIC_THREADS = 4
# Supertonic's card sessions: cuDNN's default convolution search makes every read of a new length take ten times as long,
# and the arena is kept to what is asked of it beside the converter.
CARD_PROVIDER = ("CUDAExecutionProvider",
                 {"cudnn_conv_algo_search": "HEURISTIC", "arena_extend_strategy": "kSameAsRequested"})
# How long libsndfile may hold an OGG page back, in milliseconds (its SFC_SET_OGG_PAGE_LATENCY_MS, 0x1302); the
# default holds about a second of sound before the first byte of the stream goes out.
PAGE_LATENCY_MS = 100.0
# How often the answer looks at the caller's end while it waits for the next piece: a caller that goes away
# mid-line must be noticed even when no write is there to fail.
CALLER_POLL_S = 0.25
# The rate the reader's codec makes sound at.
READ_RATE = 44_100
# How long an `opus` line waits for the reader before it is spoken without it.
READER_WAIT_S = float(os.environ.get("BMO_READER_WAIT_S", "120"))
# How often the maker asks whether the turn carries on while the reader has lines in hand.
KEEP_S = float(os.environ.get("BMO_READER_KEEP_S", "1"))


class Gone(Exception):
    """The caller closed its end while the line was still on its way: the stream is left unterminated."""


@dataclass(frozen=True)
class Reading:
    """A voice's `[reading]` table: how the reader reads after the voice's clip."""

    reference_words: str
    temperature: float
    top_p: float
    breaths: bool
    gain_db: float
    # How names are respelled for the reading (`reading.named`).
    names: tuple[dict, ...] = ()


@dataclass(frozen=True)
class Effect:
    """A voice's `[effect]` table: the filter graph laid over its speech, and the levels it is blended in by."""

    filter: str
    delay_ms: float
    gain_db: float
    low_db: float
    high_db: float
    hold_ms: float


@dataclass(frozen=True)
class Voice:
    """One installed voice, as its folder declares it."""

    folder: Path
    base_voice: str
    language: str
    f0_median_hz: float
    index_rate: float
    protect: float
    speed: float = USUAL_SPEED
    intonation: float = 1.0
    reading: Reading | None = None
    effect: Effect | None = None


class Refused(Exception):
    def __init__(self, status: int, code: str, why: str) -> None:
        super().__init__(why)
        self.status = status
        self.code = code


def journal(said: str) -> None:
    print(f"voice-speech: {said}", file=sys.stderr, flush=True)


def table_of(said: dict, name: str, texts: tuple[str, ...], numbers: dict, flags: tuple[str, ...] = ()) -> dict | None:
    """The fields of the voice's table `name`, every one of them given and within its range; None where the voice has
    no such table."""
    table = said.get(name)

    if table is None:
        return None

    if not isinstance(table, dict):
        raise ValueError(f"its voice.toml gives a {name} that is no table")

    for field in texts:
        if not isinstance(table.get(field), str) or not table[field].strip():
            raise ValueError(f"its voice.toml names no {name}.{field}")

    for field in flags:
        if type(table.get(field)) is not bool:
            raise ValueError(f"its voice.toml gives no true or false for {name}.{field}")

    for field, (least, most) in numbers.items():
        if type(table.get(field)) not in (int, float) or not least <= table[field] <= most:
            raise ValueError(f"its voice.toml gives a {name}.{field} that is not a number from {least} to {most}")

    return ({field: table[field] for field in (*texts, *flags)}
            | {field: float(table[field]) for field in numbers})


def names_of(table: dict | None) -> tuple[dict, ...]:
    """The `names` of a voice's `[reading]` table, none where it gives none."""
    names = [] if table is None else table.get("names", [])

    if not isinstance(names, list):
        raise ValueError("its voice.toml gives reading.names that are no list")

    for name in names:
        readings = [name.get(field) for field in ("latin", "other") if field in name] if isinstance(name, dict) else []

        if (not readings or type(name.get("address", False)) is not bool
                or any(not isinstance(said, str) or not said.strip() for said in (name.get("written"), *readings))):
            raise ValueError("each of its reading.names gives what is written and a latin or other reading, and address "
                             "as true or false")

    return tuple(names)


def voice_at(folder: Path) -> Voice:
    """The voice a folder holds; `ValueError` or `OSError` saying why where it holds none."""
    with (folder / "voice.toml").open("rb") as file:
        said = tomllib.load(file)

    if said.get("engine") != MODEL:
        raise ValueError(f"its voice.toml does not name the engine {MODEL}")

    for name in ("model.pth", "model.index"):
        if not (folder / name).is_file():
            raise ValueError(f"it holds no {name}")

    for field in ("base_voice", "language"):
        if not isinstance(said.get(field), str) or said[field] == "":
            raise ValueError(f"its voice.toml names no {field}")

    for field in ("f0_median_hz", "index_rate", "protect"):
        if type(said.get(field)) not in (int, float):
            raise ValueError(f"its voice.toml gives no number for {field}")

    if said["f0_median_hz"] <= 0:
        raise ValueError("its voice.toml gives an f0_median_hz that is not above zero")

    speed, intonation = said.get("speed", USUAL_SPEED), said.get("intonation", 1.0)

    if type(speed) not in (int, float) or not SLOWEST_SPEED <= speed <= FASTEST_SPEED:
        raise ValueError(f"its voice.toml gives a speed that is not a number from {SLOWEST_SPEED} to {FASTEST_SPEED}")

    if type(intonation) not in (int, float) or not 0 < intonation <= MOST_INTONATION:
        raise ValueError(f"its voice.toml gives an intonation that is not a number above 0, {MOST_INTONATION} at most")

    reading = table_of(said, "reading", ("reference_words",), READING_NUMBERS, ("breaths",))
    effect = table_of(said, "effect", ("filter",), EFFECT_NUMBERS)

    if reading is not None and not (folder / REFERENCE_CLIP).is_file():
        raise ValueError(f"it holds no {REFERENCE_CLIP}")

    if effect is not None and not effect["low_db"] < effect["high_db"]:
        raise ValueError("its voice.toml gives an effect.low_db that is not below effect.high_db")

    return Voice(folder, said["base_voice"], said["language"], float(said["f0_median_hz"]),
                 float(said["index_rate"]), float(said["protect"]), float(speed), float(intonation),
                 None if reading is None else Reading(**reading, names=names_of(said["reading"])),
                 None if effect is None else Effect(**effect))


def voice_named(voices: Path, name: str) -> Voice:
    """The installed voice of this name: one folder directly under the voices folder, hidden ones left out."""
    if name != Path(name).name or name.startswith("."):
        raise Refused(404, "voice-not-installed", f"there is no voice {name}")

    try:
        return voice_at(voices / name)
    except (OSError, ValueError) as why:
        raise Refused(404, "voice-not-installed", f"there is no voice {name}: {why}") from None


def installed(voices: Path) -> list[str]:
    names = []

    for folder in sorted(voices.iterdir()) if voices.is_dir() else []:
        if folder.name.startswith(".") or not folder.is_dir():
            continue

        try:
            voice_at(folder)
        except (OSError, ValueError) as why:
            journal(f"{folder.name} is no voice: {why}")
            continue

        names.append(folder.name)

    return names


def sentences(text: str) -> list[str]:
    return [piece
            for part in SENTENCE_END.split(text) if part.strip()
            for piece in textwrap.wrap(part.strip(), LONGEST_PIECE, break_on_hyphens=False)]


def pieces_of(text: str) -> list[str]:
    """The line's pieces in the order they are made, each a run of sentences read together: up to `FIRST_PIECE`
    characters in the first and `LONGEST_PIECE` in every later one. A first sentence longer than `FIRST_PIECE`
    is cut at its last comma within it."""
    parts = sentences(text)

    if parts and len(parts[0]) > FIRST_PIECE:
        head = parts[0]
        cut = head.rfind(",", 0, FIRST_PIECE + 1)

        if cut > 0:
            tail = head[cut + 1:].strip()
            parts = [head[:cut + 1], *([tail] if tail else []), *parts[1:]]

    pieces = parts[:1]

    for part in parts[1:]:
        joined = f"{pieces[-1]} {part}"

        if len(joined) <= (FIRST_PIECE if len(pieces) == 1 else LONGEST_PIECE):
            pieces[-1] = joined
        else:
            pieces.append(part)

    return pieces


def out_of_card_memory(failure: Exception) -> bool:
    """Whether onnxruntime failed for want of card memory, which it names in its message alone."""
    said = str(failure)

    return "out of memory" in said.lower() or "Failed to allocate memory" in said


def move_converter(converter, device: str) -> None:
    """Every model the converter holds, moved in place."""
    models = [converter.hubert_model, converter.net_g]
    pitch = converter.vc.f0_models.get("rmvpe") if converter.vc is not None else None

    if pitch is not None:
        models += [pitch.model.model, pitch.model.mel_extractor]

    for model in models:
        if model is not None:
            model.to(device)


def trimmed(audio):
    """The piece with its silent start and end cut: whatever lies outside the first and the last sample above
    `TRIM_BELOW_PEAK_DB` under its peak."""
    loud = np.flatnonzero(np.abs(audio) >= np.max(np.abs(audio)) * 10 ** (-TRIM_BELOW_PEAK_DB / 20))

    return audio[loud[0]:loud[-1] + 1] if loud.size else audio


PAUSE = np.zeros(int(PIECE_PAUSE * RATE), dtype=np.float32)


def heard_sound(raw: bytes):
    """A WAV body as the samples the hearing model hears: mono, at `HEAR_RATE`."""
    try:
        with sf.SoundFile(io.BytesIO(raw)) as file:
            if file.format not in ("WAV", "WAVEX"):
                raise Refused(400, "bad-request", "a sound to hear is a WAV")

            sound, rate = file.read(dtype="float32", always_2d=True), file.samplerate
    except sf.SoundFileError:
        raise Refused(400, "bad-request", "a sound to hear is a WAV") from None

    sound = sound.mean(axis=1)

    return sound if rate == HEAR_RATE else soxr.resample(sound, rate, HEAR_RATE)


def names_heard(text: str, names: list[str]) -> list[str]:
    """The words of a text that are a listened-for name, a particle written onto it or not."""
    heads = tuple(head for name in names for head in re.findall(r"\w+", name))

    return [word for word in re.findall(r"\w+", text) if word.startswith(heads)] if heads else []


def silent(sound) -> bool:
    frame = HEAR_RATE * 30 // 1000
    frames = sound[:len(sound) // frame * frame].reshape(-1, frame)

    return not frames.size or float(np.sqrt(np.mean(frames ** 2, axis=1).max())) < SILENT_RMS


class Hearer:
    """Qwen3-ASR, resident in two copies as the converter is: one on the processor, and one for the card that waits in
    host memory while the card is away."""

    def __init__(self, card: CardTurn) -> None:
        self.card = card
        self.features = None
        self.processor_copy = None
        self.card_copy = None
        self.on_card = False
        # Held while the card copy moves or hears.
        self.card_lock = threading.Lock()
        self.processor_lock = threading.Lock()

    def load(self) -> None:
        """Both copies read from the folder the setup fetched; nothing is downloaded here."""
        import torch
        from huggingface_hub import snapshot_download
        from transformers import AutoModelForMultimodalLM, AutoProcessor

        folder = snapshot_download(os.environ["HEARING_MODEL"], revision=os.environ["HEARING_MODEL_REVISION"],
                                   cache_dir=os.environ["HEARING_CACHE_DIR"], local_files_only=True)
        self.reader = AutoProcessor.from_pretrained(folder)
        # Answers made together end where their own prompt does.
        self.reader.tokenizer.padding_side = "left"
        # A prefix's own tokenizer: it is used outside the hearing locks, and the processor's sets state on every call.
        self.cutter = copy.deepcopy(self.reader.tokenizer)
        # The turn that carries a sound, up to where the answer starts; the same for every sound.
        self.turn = self._turn()
        self.processor_copy = AutoModelForMultimodalLM.from_pretrained(folder, dtype=torch.float32)
        self.card_copy = AutoModelForMultimodalLM.from_pretrained(folder, dtype=torch.float16)

    def _turn(self, context: str | None = None) -> str:
        messages = [{"role": "system", "content": [{"type": "text", "text": context}]}] if context else []
        messages.append({"role": "user", "content": [{"type": "audio", "audio": np.zeros(HEAR_RATE, dtype=np.float32)}]})

        return self.reader.apply_chat_template([messages], add_generation_prompt=True, tokenize=False)[0]

    def stand(self) -> None:
        """The card copy moved onto the card and warmed on a second of nothing, so no utterance pays for it."""
        import torch

        with self.card_lock:
            if self.on_card or not self.card.held():
                return

            try:
                self.card_copy.to("cuda")
                self._take_down(self.card_copy, np.zeros(HEAR_RATE, dtype=np.float32), [self.turn])
                self.on_card = True
                journal("the card hearer stands")
            except Exception as failure:
                self.card_copy.to("cpu")
                torch.cuda.empty_cache()
                journal(f"the card hearer did not stand up, so sound is heard on the processor: "
                        f"{type(failure).__name__}: {failure}")

    def park(self) -> None:
        with self.card_lock:
            if self.on_card:
                self.card_copy.to("cpu")
                self.on_card = False

    def hear(self, sound, language: str | None, prefix: str | None = None,
             names: list[str] | None = None) -> tuple[str, str]:
        """The sound's words and the device they were heard on. A held card is asked to carry on first, as before a
        piece, so a resting turn is not taken for an idle one. A language given starts the answer in it, and the model
        names one itself otherwise. A prefix is what was heard of the sound's start: the answer goes on from it, and
        the words handed back are both. Names to listen for in a short sound are given to a second answer made beside
        the first."""
        said = ""
        start = ""
        kept = []

        if language is not None:
            from transformers.models.qwen3_asr.processing_qwen3_asr import resolve_language

            said = f"language {resolve_language(language)}<asr_text>"

        if len(sound) > NAMED_SECONDS * HEAR_RATE:
            names = None

        if prefix:
            kept = self._kept(prefix)
            start = self.cutter.decode(kept)

        turns = [self.turn] + ([self._turn(f"Vocabulary: {', '.join(names)}.")] if names else [])
        # The answer with the names is made from the sound's start, so a name an earlier answer missed is not held to.
        prompts = [turns[0] + said + start] + [turn + said for turn in turns[1:]]

        def heard(model) -> str:
            answers = self._take_down(model, sound, prompts, kept)

            return self._named(model, sound, self.turn + said, answers, names) if names else answers[0]

        if self.card.ready() and self.card.keep(0.0):
            with self.card_lock:
                if self.on_card and self.card.ready():
                    try:
                        return heard(self.card_copy), "card"
                    except Exception as failure:
                        if not out_of_card_memory(failure):
                            raise

                        journal("the card has no room; this utterance is heard on the processor")

        with self.processor_lock:
            return heard(self.processor_copy), "processor"

    def _kept(self, prefix: str) -> list[int]:
        """The tokens of a prefix the answer goes on from: all but its last ones, and more where a character would
        be left cut."""
        kept = self.cutter.encode(prefix, add_special_tokens=False)[:-PREFIX_HEARD_AGAIN]

        while kept and "\ufffd" in self.cutter.decode(kept):
            kept.pop()

        return kept

    def _named(self, model, sound, asked: str, answers: list[str], names: list[str]) -> str:
        """The answer made with the names, where it brings one in and the sound bears it, else the one made without.
        `asked` is the prompt without them, under which both are weighed."""
        plain, named = answers
        already = names_heard(plain, names)
        brought = names_heard(named, names)

        if all(word in already for word in brought):
            return plain

        alone = len(brought) == len(re.findall(r"\w+", named))
        short = self._likelihood(model, sound, asked, plain) - self._likelihood(model, sound, asked, named)

        return named if short <= (NAMES_ALONE_SHORT if alone else NAMED_SHORT) else plain

    def _likelihood(self, model, sound, asked: str, answer: str) -> float:
        """The log probability the model gives an answer to a prompt."""
        import torch

        start = self.reader(text=[asked], audio=[sound], sampling_rate=HEAR_RATE,
                            return_tensors="pt")["input_ids"].shape[1]
        inputs = self.reader(text=[asked + answer], audio=[sound], sampling_rate=HEAR_RATE,
                             return_tensors="pt").to(model.device, model.dtype)
        ids = inputs["input_ids"][0]

        with torch.inference_mode():
            chances = model(**inputs).logits[0].float().log_softmax(-1)

        return float(chances[list(range(start - 1, len(ids) - 1)), ids[start:]].sum())

    def _take_down(self, model, sound, prompts: list[str], kept: list[int] | None = None) -> list[str]:
        import torch

        inputs = self.reader(text=prompts, audio=[sound] * len(prompts), sampling_rate=HEAR_RATE,
                             return_tensors="pt", padding=True).to(model.device, model.dtype)
        most = HEAR_TOKENS_BASE + HEAR_TOKENS_PER_SECOND * len(sound) // HEAR_RATE

        with torch.inference_mode():
            heard = model.generate(**inputs, max_new_tokens=most)

        new = heard[:, inputs["input_ids"].shape[1]:]

        # Decoded in one, so no space or character is lost where the answer goes on from the prefix.
        if kept:
            plain, *others = new.tolist()
            new = [kept + plain, *others]

        return [text.strip() for text in self.reader.decode(new, return_format="transcription_only")]


class Job:
    """One line on its way: the pieces still to be made, the one made and waiting for its answer, and what
    the first piece took."""

    def __init__(self, voice: Voice, pieces: list[str]) -> None:
        self.voice = voice
        self.pieces = pieces
        self.at = time.monotonic()
        self.made_at = self.at
        self.made = 0
        self.started = False
        self.done = False
        self.canceled = False
        self.failure: Refused | None = None
        self.timing: dict = {}
        self.devices: list[str] = []
        self.read_devices: list[str] = []
        self.held: list = []
        self.ready = threading.Condition(threading.Lock())
        self.woken = None

    def deliver(self, audio, read_device: str, device: str, timing: dict | None) -> None:
        with self.ready:
            self.held.append(audio)
            self.started = True
            self.made += 1
            self.made_at = time.monotonic()
            self.devices.append(device)
            self.read_devices.append(read_device)

            if timing is not None:
                self.timing = timing

            self.ready.notify_all()

    def take(self, gone=None):
        """The next piece's audio, None where the line ended, or the failure raised that ended it. The
        maker is woken once the piece is off the line: a piece is made only for a line whose one before
        it has been handed on. `gone`, asked every `CALLER_POLL_S` while the piece is waited for, says
        whether the caller has left; when it does, `Gone` is raised."""
        with self.ready:
            while not self.held and not self.done and self.failure is None:
                self.ready.wait(CALLER_POLL_S)

                if gone is not None and gone():
                    raise Gone

            if self.held:
                audio = self.held.pop(0)

                if self.woken is not None:
                    self.woken()

                return audio

            if self.failure is not None:
                raise self.failure

            return None

    def finish(self, failure: Refused | None = None) -> None:
        with self.ready:
            self.done = True
            self.failure = failure
            self.ready.notify_all()

    def cancel(self) -> None:
        with self.ready:
            self.canceled = True
            self.ready.notify_all()


class Producer(threading.Thread):
    """The server's one maker of pieces: the lines in hand are served a piece at a time, a line that has
    made nothing yet first and the rest in turn, so no line's first sound waits behind another's length.
    Where the card is held, each piece asks the turn whether it carries on before it is made."""

    def __init__(self, service: "Service") -> None:
        super().__init__(daemon=True, name="speech-producer")
        self.service = service
        self.cond = threading.Condition(threading.Lock())
        self.queue: list[Job] = []

    def submit(self, job: Job) -> None:
        job.woken = self.wake

        if self.service.card_allowed:
            self.service.card.want()

        with self.cond:
            self.queue.append(job)
            self.cond.notify()

    def wake(self) -> None:
        with self.cond:
            self.cond.notify_all()

    def drop(self, job: Job) -> None:
        with self.cond:
            if job in self.queue:
                self.queue.remove(job)

    def run(self) -> None:
        while True:
            with self.cond:
                while True:
                    job = self._pick()

                    if job is not None:
                        break

                    if self.service.narrating:
                        if not self.cond.wait(KEEP_S):
                            break
                    else:
                        self.service.card.rest()
                        self.cond.wait()

            if job is None:
                self.service.keep_narrating()
                continue

            try:
                self._make(job)
            except Exception as failure:
                journal(f"the maker faulted: {type(failure).__name__}: {failure}")
                job.finish(Refused(500, "speaking-failed", "the speech server faulted"))

    def _pick(self) -> Job | None:
        for job in self.queue:
            if not job.started and not job.done and not job.canceled:
                return job

        for at, job in enumerate(self.queue):
            if not job.done and not job.canceled and not job.held:
                self.queue.append(self.queue.pop(at))

                return job

        self.queue = [job for job in self.queue if not job.done and not job.canceled]

        return None

    def _make(self, job: Job) -> None:
        piece = job.pieces[job.made]
        waited_s = time.monotonic() - (job.at if job.made == 0 else job.made_at)
        def keep() -> bool:
            return self.service.card_allowed and self.service.card.keep(waited_s)

        on_card = keep()
        began = time.monotonic()

        try:
            audio, read_device, device, read_s, convert_s = self.service.make_piece(job.voice, piece, on_card, keep)
        except Refused as refused:
            job.finish(refused)

            return
        except Exception as failure:
            journal(f"speaking failed: {type(failure).__name__}: {failure}")
            job.finish(Refused(500, "speaking-failed", f"speaking failed: {failure}"))

            return

        timing = None

        if job.made == 0:
            timing = {
                "queueMs": round((began - job.at) * 1000),
                "readMs": round(read_s * 1000),
                "convertMs": round(convert_s * 1000),
                "readDevice": read_device,
                "device": device,
            }

        job.deliver(audio, read_device, device, timing)

        if job.made >= len(job.pieces):
            job.finish()


class Service:
    """What the server holds: where the voices and Applio stand, the token, the models that stay up, the
    card turn and the producer of pieces."""

    def __init__(self, args: argparse.Namespace, token: str) -> None:
        self.voices = Path(args.voices).resolve()
        self.applio = Path(args.applio).resolve()
        self.token = token
        self.work = Path(tempfile.mkdtemp(prefix="voice-speech."))
        self._styles: dict[str, object] = {}
        self.card_allowed = True
        self.card_converter = None
        # The card copy of the converter while the card is away, its models in host memory.
        self.parked_converter = None
        self.card_reader = None
        # Held while the card reader stands up, reads or is dropped.
        self.reader_lock = threading.Lock()
        self.tts = None
        self.processor = None
        self._kept = None
        self._converter_class = None
        # The intonation of the conversion each thread has in hand: the maker and the turn's warming convert at once.
        self._converting = threading.local()
        self.card = CardTurn(
            os.environ.get("BMO_CARD_SERVICE", "voice"), Path(args.gpu_lock).expanduser(),
            on_ready=self.card_ready, on_yield=self.card_yield, log=journal,
        )
        self.hearer = Hearer(self.card)
        self.producer = Producer(self)
        # The reader's process, None where the server is given no reader.
        self.narrator = None
        # The lines waiting for the reader or being read by it.
        self.narrating = 0
        self.narrating_lock = threading.Lock()

        if args.reader is not None:
            fish = Path(args.reader).resolve()
            self.narrator = Narrator(
                [str(fish / ".venv/bin/python"), str(Path(__file__).resolve().parent / "voice-reader.py"),
                 "--fish", str(fish), "--base", str(Path(args.weights).resolve()),
                 "--compiled", str(Path(args.compiled).resolve())],
                on_ready=self.narrator_stands, on_lost=self.narrator_lost, log=journal,
            )

    def load(self) -> None:
        """The models stand up once, before the server answers anything: Supertonic on the processor and the
        converter's processor copy, both warmed onto the first installed voice so no first line pays their
        reading. Applio is a checkout and no installed package: it is imported, and finds its models, from the
        folder `--applio` names, which becomes the working folder of the whole server."""
        os.chdir(self.applio)
        sys.path.insert(0, str(self.applio))
        from rvc.configs.config import inference_config
        from rvc.infer.infer import VoiceConverter
        from rvc.lib.predictors.f0 import RMVPE
        from supertonic import TTS

        class Kept(VoiceConverter):
            # `convert_audio` lets its models go after every file; the server keeps them, and ends the card
            # copy itself once the turn is let go.
            def cleanup_model(self) -> None:
                pass

        self._widen(RMVPE)
        self._converter_class = VoiceConverter
        self._kept = Kept
        self.tts = TTS(intra_op_num_threads=SUPERTONIC_THREADS)
        cpu = inference_config()
        cpu.device = "cpu"
        cpu.gpu_name = None
        self.processor = Kept(cpu)
        self.hearer.load()
        warm = self._warm_voice()

        if warm is not None:
            self._convert(self.processor, warm, self._silence(), self.work / "warm-processor.wav")

        self.producer.start()
        self.card.start()

    def _widen(self, predictor) -> None:
        """Applio takes no intonation of its own, so the curve its pitch reader answers is widened before Applio
        shifts it. The class is wrapped, since a converter that changes voices makes its readers anew."""
        read, converting = predictor.get_f0, self._converting

        def get_f0(reader, *args, **kwargs):
            return widened(read(reader, *args, **kwargs), converting.intonation)

        predictor.get_f0 = get_f0

    def _warm_voice(self) -> Voice | None:
        names = installed(self.voices)

        return voice_at(self.voices / names[0]) if names else None

    def _silence(self) -> Path:
        path = self.work / "silence.wav"

        if not path.is_file():
            sf.write(path, np.zeros(self.tts.sample_rate // 10, dtype=np.float32), self.tts.sample_rate)

        return path

    def card_ready(self) -> None:
        """The turn's weights go on the card: the parked converter moves back, or one stands up, warmed onto the
        first installed voice so no line pays its reading while the card is held. The card reader and the card hearer
        then stand up on threads of their own, so no piece waits for them."""
        converter, self.parked_converter = self.parked_converter, None

        if converter is None:
            converter = self._kept()
            warm = self._warm_voice()

            if warm is not None:
                self._convert(converter, warm, self._silence(), self.work / "warm-card.wav")
        else:
            move_converter(converter, converter.config.device)

        self.card_converter = converter
        voice = None if self.narrator is None else self._reading_voice()

        if voice is None:
            threading.Thread(target=self._stand_reader, daemon=True, name="card-reader").start()
        else:
            self._load_narrator(voice)

        threading.Thread(target=self.hearer.stand, daemon=True, name="card-hearer").start()

    def card_yield(self) -> None:
        """Everything of the server comes off the card before its lock is let go: a reader standing up or reading is
        waited for and dropped, then the hearer's card copy and the converter are parked."""
        if self.narrator is not None:
            self.narrator.leave()

        with self.reader_lock:
            self.card_reader = None
            self.hearer.park()
            self._park_converter()

    def _park_converter(self) -> None:
        import torch

        if self.card_converter is not None:
            move_converter(self.card_converter, "cpu")
            self.parked_converter, self.card_converter = self.card_converter, None

        gc.collect()
        torch.cuda.empty_cache()

    def _load_narrator(self, voice: Voice) -> None:
        """Called with the card lock held. The reader takes the room Supertonic's sessions would; the converter stays
        until it stands."""
        with self.reader_lock:
            self.card_reader = None

        self.narrator.load(narrated(voice))

    def _load_narrator_where_held(self, voice: Voice) -> None:
        with self.card.card_lock:
            if self.card.ready():
                self._load_narrator(voice)

    def _reading_voice(self) -> Voice | None:
        for name in installed(self.voices):
            voice = voice_at(self.voices / name)

            if voice.reading is not None:
                return voice

        return None

    def narrator_stands(self) -> None:
        """The reader is on the card: the converter leaves it, its lines going to the reader from here on."""
        journal("the reader stands")

        with self.card.card_lock:
            if self.narrator.ready():
                with self.reader_lock:
                    self.card_reader = None
                    self._park_converter()

    def narrator_lost(self) -> None:
        """The reader ended: lines are spoken without it, Supertonic back on the card where the turn holds it."""
        journal("the reader has ended")

        with self.card.card_lock:
            if not self.card.ready():
                return

            if self.card_converter is None and self.parked_converter is not None:
                self.card_converter, self.parked_converter = self.parked_converter, None
                move_converter(self.card_converter, self.card_converter.config.device)

        self._stand_reader()

    def narrate(self, voice: Voice) -> None:
        """A line for the reader is in hand: the turn is asked for, and a reader that does not stand is put up where
        the card is already held."""
        with self.narrating_lock:
            self.narrating += 1

        self.card.want()

        # On its own thread: a live line never waits for whatever holds the card lock.
        if not self.narrator.ready():
            threading.Thread(target=self._load_narrator_where_held, args=(voice,), daemon=True,
                             name="reader-load").start()

        self.producer.wake()

    def narrated_line_done(self) -> None:
        with self.narrating_lock:
            self.narrating -= 1

        self.producer.wake()

    def keep_narrating(self) -> None:
        """The turn asked, between the reader's blocks, whether it carries on."""
        if not self.card_allowed:
            return

        self.card.want()

        if self.card.ready():
            self.card.keep(0.0)

    def _stand_reader(self) -> None:
        with self.reader_lock:
            # A card let go since the thread was started has no converter on it.
            if self.card_reader is not None or self.card_converter is None:
                return

            if self.narrator is not None and self.narrator.holds_card():
                return

            try:
                reader = self._new_reader()
                warm = self._warm_voice()

                if warm is not None:
                    reader.synthesize("Ready.", voice_style=self.style(warm), lang=warm.language,
                                      speed=warm.speed)

                self.card_reader = reader
                journal("the card reader stands")
            except Exception as failure:
                journal(f"the card reader did not stand up, so lines are read on the processor: "
                        f"{type(failure).__name__}: {failure}")

    def _new_reader(self):
        """Supertonic as `tts` is, its four models in sessions on the card."""
        # torch loads the CUDA libraries the sessions stand on.
        import torch  # noqa: F401
        import onnxruntime
        from supertonic import config
        from supertonic.core import Supertonic

        options = onnxruntime.SessionOptions()
        options.intra_op_num_threads = SUPERTONIC_THREADS
        sessions = []

        for path in (config.DP_ONNX_REL_PATH, config.TEXT_ENC_ONNX_REL_PATH,
                     config.VECTOR_EST_ONNX_REL_PATH, config.VOCODER_ONNX_REL_PATH):
            session = onnxruntime.InferenceSession(Path(self.tts.model_dir) / path, sess_options=options,
                                                   providers=[CARD_PROVIDER, "CPUExecutionProvider"])

            if session.get_providers()[0] != CARD_PROVIDER[0]:
                raise RuntimeError("onnxruntime opened no session on the card")

            sessions.append(session)

        reader = copy.copy(self.tts)
        reader.model = Supertonic(self.tts.model.cfgs, self.tts.model.text_processor, *sessions)

        return reader

    def style(self, voice: Voice):
        if voice.base_voice not in self._styles:
            self._styles[voice.base_voice] = self.tts.get_voice_style(voice_name=voice.base_voice)

        return self._styles[voice.base_voice]

    def unsayable(self, text: str) -> None:
        """The whole line read through before its first byte: characters Supertonic reads none of are a refusal,
        never a stream cut short."""
        readable, chars = self.tts.model.text_processor.validate_text(text)

        if not readable:
            raise Refused(400, "unsayable-input", f"Found {len(chars)} unsupported character(s): {chars}")

    def make_piece(self, voice: Voice, piece: str, on_card: bool, keep):
        """One piece read by Supertonic and given the voice's timbre, each on the card where the turn holds it ready
        and on the processor otherwise, cut of its silent start and end and brought to one level on its own, since the
        pieces leave as they are made. Where the turn was not held before the read, `keep` is asked again before the
        conversion, so a card that came meanwhile is used."""
        read_path, made_path = self.work / "read.wav", self.work / "made.wav"

        began = time.monotonic()

        try:
            wav = self._read_on_card(voice, piece) if on_card else None
            read_device = "card"

            if wav is None:
                wav, _ = self.tts.synthesize(piece, voice_style=self.style(voice), lang=voice.language,
                                             speed=voice.speed)
                read_device = "processor"
        except ValueError as why:
            raise Refused(400, "unsayable-input", str(why)) from None

        sf.write(read_path, wav.squeeze(), self.tts.sample_rate)
        read_s = time.monotonic() - began
        on_card = on_card or keep()

        began = time.monotonic()

        if on_card and self._convert_on_card(voice, read_path, made_path):
            device = "card"
        else:
            self._convert(self.processor, voice, read_path, made_path)
            device = "processor"

        convert_s = time.monotonic() - began
        audio, rate = sf.read(made_path, dtype="float32")
        audio = levelled(trimmed(soxr.resample(audio, rate, RATE).astype(np.float32)), RATE)

        return audio, read_device, device, read_s, convert_s

    def _read_on_card(self, voice: Voice, piece: str):
        """The piece's sound read on the card, or None where the reader does not stand ready or the card has no
        room left for it."""
        if not self.card.ready() or not self.reader_lock.acquire(blocking=False):
            return None

        try:
            if self.card_reader is None or not self.card.ready():
                return None

            return self.card_reader.synthesize(piece, voice_style=self.style(voice), lang=voice.language,
                                               speed=voice.speed)[0]
        except Exception as failure:
            if not out_of_card_memory(failure):
                raise

            journal("the card has no room; this piece is read on the processor")

            return None
        finally:
            self.reader_lock.release()

    def _convert_on_card(self, voice: Voice, read_path: Path, made_path: Path) -> bool:
        """The piece given to the card where the turn is held, waited for while its weights are on their way; the
        processor answers for this one piece where the turn is not held or the card has no room left for it."""
        if not self.card.held():
            return False

        self.card.card_lock.acquire()

        try:
            converter = self.card_converter

            if converter is None or not self.card.ready():
                return False

            self._convert(converter, voice, read_path, made_path)

            return True
        except Exception as failure:
            if type(failure).__name__ != "OutOfMemoryError":
                raise

            journal("the card has no room; this piece goes to the processor")

            return False
        finally:
            self.card.card_lock.release()

    def _convert(self, converter, voice: Voice, read_path: Path, made_path: Path) -> None:
        self._converting.intonation = voice.intonation
        converter.convert_audio(
            audio_input_path=str(read_path),
            audio_output_path=str(made_path),
            model_path=str(voice.folder / "model.pth"),
            index_path=str(self.index_of(voice)),
            # The semitones that bring this piece's median f0 to the voice's own.
            proposed_pitch=True,
            proposed_pitch_threshold=voice.f0_median_hz,
            index_rate=voice.index_rate,
            protect=voice.protect,
            f0_method="rmvpe",
            embedder_model="contentvec",
        )

    def index_of(self, voice: Voice) -> Path:
        """The voice's index under a name Applio will take: it rewrites `trained` in an index's path to `added`,
        which a voice's name may hold."""
        link = self.work / f"{voice.folder.name}.index"

        if not link.is_symlink():
            try:
                link.symlink_to(voice.folder / "model.index")
            except FileExistsError:
                # The maker and the turn's warming can reach the same voice at the same moment.
                pass

        return link

    def set_card(self, use: bool) -> None:
        """The card policy: a ban empties the card before it is answered, an allowance comes back to the seat."""
        self.card_allowed = use

        if use:
            self.card.allow()
        else:
            self.card.forbid()

    def hear(self, raw: bytes, query: str) -> dict:
        fields = urllib.parse.parse_qs(query, keep_blank_values=True)

        if set(fields) - {"language", "prefix", "names"}:
            raise Refused(400, "bad-request", "a hearing's query names its language, its prefix and its names alone")

        language = fields.get("language", [None])[0]
        prefix = fields.get("prefix", [None])[0]
        names = [name.strip() for name in fields.get("names", [""])[0].split(",") if name.strip()]

        if prefix is not None and language is None:
            raise Refused(400, "bad-request", "a hearing with a prefix names its language")

        if names and language is None:
            raise Refused(400, "bad-request", "a hearing with names names its language")

        sound = heard_sound(raw)
        text, device, began = "", "none", time.monotonic()

        if not silent(sound):
            if self.card_allowed:
                self.card.want()

            try:
                text, device = self.hearer.hear(sound, language, prefix, names)
            except ValueError as why:
                raise Refused(400, "bad-request", str(why)) from None
            except Exception as failure:
                journal(f"hearing failed: {type(failure).__name__}: {failure}")
                raise Refused(500, "hearing-failed", "the sound could not be heard") from None
            finally:
                # The maker alone rests the turn, and it is woken to do so where no line is in hand.
                self.producer.wake()

        hear_ms = round((time.monotonic() - began) * 1000)
        journal(f"heard {len(sound) / HEAR_RATE:.2f}s of sound in {hear_ms} ms on {device}")

        return {"text": text, "seconds": round(len(sound) / HEAR_RATE, 3),
                "timings": {"hearMs": hear_ms, "device": device}}

    def asked(self, request) -> tuple[Voice, str, str, str | None]:
        if not isinstance(request, dict) or set(request) - FIELDS:
            raise Refused(400, "bad-request", f"a request is a JSON object of {', '.join(sorted(FIELDS))}")

        for field in ("model", "voice", "input"):
            if not isinstance(request.get(field), str) or not request[field].strip():
                raise Refused(400, "bad-request", f"a request names its {field}")

        if request["model"] != MODEL:
            raise Refused(400, "unknown-model", f"there is no model {request['model']}; the model is {MODEL}")

        if request.get("response_format") not in (None, "opus", "pcm"):
            raise Refused(400, "unsupported-format", "the speech server answers opus or pcm")

        passage = request.get("passage")

        if passage is not None and (not isinstance(passage, str) or not 1 <= len(passage) <= MOST_PASSAGE):
            raise Refused(400, "bad-request", f"a passage is 1 to {MOST_PASSAGE} characters")

        return (voice_named(self.voices, request["voice"]), request["input"],
                request.get("response_format") or "opus", passage)


def narrated(voice: Voice) -> dict:
    """The voice as the reader is told it."""
    reading = voice.reading

    return {"folder": str(voice.folder), "reference_words": reading.reference_words,
            "temperature": reading.temperature, "top_p": reading.top_p, "breaths": reading.breaths,
            "names": list(reading.names)}


class OggWriter:
    """One unbroken OGG/Opus stream written as HTTP chunks: libsndfile's pages are pushed out as they are made,
    held `PAGE_LATENCY_MS` at most, and each burst of bytes goes as one chunk. The stream is only ever written
    forward; a rewrite would break the chunk framing, so it is refused."""

    # The rate of the samples `piece` takes and of those written.
    rate = RATE

    def __init__(self, out) -> None:
        self.out = out
        self.buffer = bytearray()
        self.position = 0
        self.length = 0
        self.file = sf.SoundFile(self, "w", RATE, 1, format="OGG", subtype="OPUS")
        latency = sf._ffi.new("double *", PAGE_LATENCY_MS)
        sf._snd.sf_command(self.file._file, 0x1302, latency, 8)

    def writable(self) -> bool:
        return True

    def seekable(self) -> bool:
        return True

    def readable(self) -> bool:
        return False

    def write(self, data) -> int:
        data = bytes(data)

        if self.position != self.length:
            raise OSError("the OGG stream was asked to rewrite what it had written")

        self.buffer += data
        self.position = self.length = self.length + len(data)

        return len(data)

    def tell(self) -> int:
        return self.position

    def seek(self, offset: int, whence: int = 0) -> int:
        self.position = {0: offset, 1: self.position + offset, 2: self.length + offset}[whence]

        return self.position

    def read(self, size: int = -1) -> bytes:
        return b""

    def piece(self, audio) -> None:
        self.file.write(audio)
        self.file.flush()
        self._chunk()

    def sound(self, samples) -> None:
        """Samples at the writer's own `rate`."""
        self.piece(samples)

    def finish(self) -> None:
        self.file.close()
        self._chunk()
        end_chunks(self.out)

    def _chunk(self) -> None:
        if not self.buffer:
            return

        chunk = bytes(self.buffer)
        self.buffer.clear()
        send_chunk(self.out, chunk)


class PcmWriter:
    """The line's sound as bare 16-bit little-endian mono samples at `PCM_RATE`, a chunk a piece."""

    rate = PCM_RATE

    def __init__(self, out) -> None:
        self.out = out

    def piece(self, audio) -> None:
        self.sound(soxr.resample(audio, RATE, PCM_RATE))

    def sound(self, samples) -> None:
        if len(samples):
            send_chunk(self.out, (np.clip(samples, -1, 1) * 32767).astype("<i2").tobytes())

    def finish(self) -> None:
        end_chunks(self.out)


def send_chunk(out, data: bytes) -> None:
    out.write(b"%X\r\n" % len(data) + data + b"\r\n")
    out.flush()


def end_chunks(out) -> None:
    out.write(b"0\r\n\r\n")
    out.flush()


# What each `response_format` is written with and answered as.
FORMATS = {"opus": (OggWriter, "audio/ogg"), "pcm": (PcmWriter, "audio/pcm")}


def handler(service: Service):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *values) -> None:
            # A line's words are never logged, and a hearing's prefix and names are in its query; the path and the status are
            # enough.
            path = urllib.parse.urlsplit(self.path).path
            journal(f"{self.command} {path} {values[1] if len(values) > 1 else ''}")

        def answer(self, status: int, body: bytes, kind: str) -> None:
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def answer_json(self, status: int, said: dict) -> None:
            self.answer(status, json.dumps(said, ensure_ascii=False).encode(), "application/json")

        def refuse(self, refused: Refused) -> None:
            self.answer_json(refused.status, {"error": {"code": refused.code, "message": str(refused)}})

        def allowed(self) -> bool:
            given = self.headers.get("Authorization", "")

            if hmac.compare_digest(given.encode(), f"Bearer {service.token}".encode()):
                return True

            self.refuse(Refused(401, "unauthorized", "a call carries the speech server's token"))

            return False

        def do_GET(self) -> None:
            if not self.allowed():
                return

            if self.path == "/v1/models":
                data = [{"id": MODEL, "object": "model", "owned_by": "bmo-voice"}]
                self.answer_json(200, {"object": "list", "data": data})
            elif self.path == "/v1/voices":
                self.answer_json(200, {"voices": installed(service.voices)})
            elif self.path == "/v1/card":
                self.answer_json(200, {"use": service.card_allowed})
            else:
                self.refuse(Refused(404, "not-found", "GET /v1/models, /v1/voices or /v1/card"))

        def do_POST(self) -> None:
            url = urllib.parse.urlsplit(self.path)
            hearing = url.path == "/v1/audio/transcriptions"
            most = MOST_SOUND if hearing else MOST_BODY
            size = int(self.headers.get("Content-Length") or 0)

            if size <= 0 or size > most:
                # The unread body would stand in front of the next request on this connection.
                self.close_connection = True
                return self.refuse(Refused(400, "bad-request", f"a request body is at most {most} bytes"))

            # Read whole before anything is answered: a reply sent while the caller is still writing resets the
            # connection.
            raw = self.rfile.read(size)

            if not self.allowed():
                return

            if hearing:
                try:
                    return self.answer_json(200, service.hear(raw, url.query))
                except Refused as refused:
                    return self.refuse(refused)

            try:
                request = json.loads(raw)
            except ValueError:
                return self.refuse(Refused(400, "bad-request", "a request body is JSON"))

            if self.path == "/v1/card":
                return self.card_policy(request)

            if self.path != "/v1/audio/speech":
                return self.refuse(Refused(404, "not-found", "POST /v1/audio/speech, /v1/audio/transcriptions or /v1/card"))

            try:
                voice, text, format, passage = service.asked(request)
            except Refused as refused:
                return self.refuse(refused)

            if voice.reading is not None and service.narrator is not None and self.read(voice, text, format, passage):
                return

            try:
                service.unsayable(text)
            except Refused as refused:
                return self.refuse(refused)

            self.speak(voice, text, format)

        def card_policy(self, request) -> None:
            if not isinstance(request, dict) or set(request) - CARD_FIELDS or not isinstance(request.get("use"), bool):
                return self.refuse(Refused(400, "bad-request", f"a card request is a JSON object of {', '.join(sorted(CARD_FIELDS))}"))

            service.set_card(request["use"])
            self.answer_json(200, {"use": service.card_allowed})

        def read(self, voice: Voice, text: str, format: str, passage: str | None) -> bool:
            """The line answered by the reader as one stream; False where it is to be spoken without it, nothing of an
            answer sent yet. A `pcm` line takes the reader only where it stands ready, an `opus` one waits for it."""
            if not service.card_allowed:
                return False

            began = time.monotonic()
            deadline = began + READER_WAIT_S
            losses = service.narrator.losses
            service.narrate(voice)

            try:
                if format == "opus":
                    service.narrator.wait_ready(losses, deadline, self.caller_gone)

                    if self.caller_gone():
                        self.close_connection = True

                        return True

                line = service.narrator.say(text, narrated(voice), passage)

                if line is None:
                    return False

                try:
                    return self.stream(line, voice, format, began, deadline)
                finally:
                    service.narrator.drop(line)
            finally:
                service.narrated_line_done()

        def stream(self, line, voice: Voice, format: str, began: float, deadline: float) -> bool:
            asked = time.monotonic()

            def waited_out() -> bool:
                # Before its first sound a line is not held for a reader that left the card.
                away = not service.narrator.ready() and (format == "pcm" or time.monotonic() >= deadline)

                return away or self.caller_gone()

            event = line.take(waited_out)

            if event is None or event[0] == "failed":
                if self.caller_gone():
                    self.close_connection = True

                    return True

                journal(f"the reader made nothing of a line ({'it was away' if event is None else event[1]}), "
                        "so it is spoken without it")

                return False

            if event[0] == "end":
                self.refuse(Refused(500, "speaking-failed", "the line made no sound"))

                return True

            now = time.monotonic()
            timing = {"queueMs": round((asked - began) * 1000), "readMs": round((now - asked) * 1000), "convertMs": 0,
                      "readDevice": "card", "device": "card", "firstMs": round((now - began) * 1000)}
            writer_class, kind = FORMATS[format]
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Speech-Timing", json.dumps(timing))
            self.end_headers()

            cut, blocks = False, 0
            speaker = None
            leveller = Leveller(voice.reading.gain_db, READ_RATE)
            writer = writer_class(self.wfile)
            resampled = soxr.ResampleStream(READ_RATE, writer.rate, 1, dtype="float32")

            try:
                if voice.effect is not None:
                    speaker = Speaker(READ_RATE, **asdict(voice.effect))

                while event is not None and event[0] == "block":
                    samples = np.frombuffer(event[1], dtype="<f4")

                    if speaker is not None:
                        samples = speaker.feed(samples)

                    writer.sound(resampled.resample_chunk(leveller.feed(samples)))
                    blocks += 1
                    # A card given up for good would leave the line waiting with no end.
                    event = line.take(lambda: not service.card_allowed or self.caller_gone())

                if event is not None and event[0] == "end":
                    if speaker is not None:
                        writer.sound(resampled.resample_chunk(leveller.feed(speaker.finish())))

                    writer.sound(resampled.resample_chunk(leveller.finish(), last=True))
                    writer.finish()
                else:
                    cut = True
            except OSError as failure:
                journal(f"a read line broke: {failure}")
                cut = True
            finally:
                if speaker is not None:
                    speaker.close()

            if cut:
                self.close_connection = True

            journal(f"line {'cut' if cut else 'read'} in {time.monotonic() - began:.2f}s · blocks {blocks}")

            return True

        def speak(self, voice: Voice, text: str, format: str) -> None:
            """The line answered as one stream: the first piece waits for the whole line to be read through,
            every piece after it goes out as it is made, and a failure or a caller that goes away after the
            first byte leaves the stream unterminated."""
            job = Job(voice, pieces_of(text))
            began = time.monotonic()
            journal(f"line asked · pieces {len(job.pieces)}")
            service.producer.submit(job)

            try:
                first = job.take(self.caller_gone)
            except Gone:
                job.cancel()
                service.producer.drop(job)
                self.close_connection = True

                return
            except Refused as refused:
                service.producer.drop(job)

                return self.refuse(refused)

            if first is None:
                service.producer.drop(job)

                return self.refuse(Refused(500, "speaking-failed", "the line made no sound"))

            timing = dict(job.timing)
            timing["firstMs"] = round((time.monotonic() - began) * 1000)
            self.send_response(200)
            writer_class, kind = FORMATS[format]
            self.send_header("Content-Type", kind)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Speech-Timing", json.dumps(timing))
            self.end_headers()

            cut = False
            writer = writer_class(self.wfile)

            try:
                writer.piece(first)

                while True:
                    audio = job.take(self.caller_gone)

                    if audio is None:
                        break

                    writer.piece(np.concatenate((PAUSE, audio)))

                writer.finish()
            except (OSError, Refused, Gone):
                cut = True

            job.cancel()
            service.producer.drop(job)

            if cut:
                self.close_connection = True

            devices = job.devices
            journal(f"line {'cut' if cut else 'spoken'} in {time.monotonic() - began:.2f}s"
                    f" · pieces {len(devices)} · card {devices.count('card')} · processor {devices.count('processor')}"
                    f" · read on card {job.read_devices.count('card')}")

        def caller_gone(self) -> bool:
            """Whether the caller closed its end: readable with nothing to peek at means it is gone."""
            readable, _, _ = select.select([self.connection], [], [], 0)

            return bool(readable) and self.connection.recv(1, socket.MSG_PEEK) == b""

    return Handler


def serve(args: argparse.Namespace) -> int:
    token_file = Path(args.token_file)

    if not token_file.is_file() or token_file.stat().st_mode & 0o777 != 0o600:
        journal(f"the token file must exist and be 0600: {token_file}")
        return 1

    token = token_file.read_text(encoding="utf-8").strip()

    if token == "":
        journal(f"the token file is empty: {token_file}")
        return 1

    service = Service(args, token)
    service.load()
    server = ThreadingHTTPServer((args.listen, args.port), handler(service))
    server.daemon_threads = True
    host, port = server.server_address[:2]
    journal(f"serving on {host}:{port} · voices {args.voices}")
    server.serve_forever()

    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--voices")
    parser.add_argument("--applio")
    parser.add_argument("--token-file")
    parser.add_argument("--listen")
    parser.add_argument("--port", type=int)
    parser.add_argument("--gpu-lock", default="~/.gpu.lock")
    parser.add_argument("--reader")
    parser.add_argument("--weights")
    parser.add_argument("--compiled")
    args = parser.parse_args()

    if None in (args.voices, args.applio, args.token_file, args.listen, args.port):
        parser.error("the server takes --voices, --applio, --token-file, --listen and --port")

    if args.reader is not None and None in (args.weights, args.compiled):
        parser.error("--reader takes --weights and --compiled with it")

    return serve(args)


if __name__ == "__main__":
    raise SystemExit(main())
