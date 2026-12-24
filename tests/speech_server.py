"""The speech server (docs/voice-plan.md, 「The speech server」), run as it is deployed and asked over HTTP, with
Supertonic and Applio's converter stood in for by packages that write down what they were asked, and the node's card
arbiter stood in for by a ticket server of these tests' own: a call without the token is refused; only an installed
voice and the server's own model are spoken; a line is answered as a chunked 48 kHz OGG/Opus stream whose first
sound arrives while a later sentence is still being made, each piece shifted to the voice's pitch and the models
read once; a piece is read on the card once the card reader stands there, and on the processor while it loads or
where the card has no room, and a card let go keeps nothing of either model; an utterance is heard by Qwen3-ASR, stood
in for too, on the card or on the processor, silence as nothing; a line is answered as bare samples where asked; a folder put in the voices folder is a voice from then on; the card is held through the node's turn and
let go when the arbiter asks, the pieces going to the processor meanwhile; lines are made by turns; a caller that
goes away stops its line; and the card may be banned and allowed again over `GET`·`POST /v1/card`.

The level a piece is brought to (`synth/level.py`) is driven on its own over made signals.

The turn itself (`synth/card_turn.py`) is also driven on its own against the stood-in arbiter: it takes the lock
only once a turn is given, rests with its ask kept open, gives way when told, comes back for the seat, takes the
lock as it comes where no arbiter answers, and never leaves the queue where one faults.

Run on the Python tests' own interpreter, which carries numpy, soundfile, soxr, scipy and pyloudnorm (README.md, 「Tests」):
`tests/speech_server.rs` runs it.
"""

import fcntl
import http.client
import http.server
import io
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import numpy as np
import pyloudnorm
import soundfile as sf

HERE = Path(__file__).resolve().parent
SERVER = HERE.parent / "synth" / "voice-speech.py"
sys.path.insert(0, str(HERE.parent / "synth"))

import card_turn  # noqa: E402
import effect  # noqa: E402
import intonation  # noqa: E402
import level  # noqa: E402

TOKEN = "a-speech-token"
# A sentence whose making a test holds is named so, and waits for the release file the server is started with.
HELD = "wait"


def alone(words: str) -> str:
    """A sentence of these words made too long to be read together with another."""
    return f"{words}{' so' * 22}."


ONE, TWO, THREE = alone("One"), alone("Two"), alone("Three")
ONE_HELD1, TWO_HELD = alone("One hold1"), alone("Two wait")

# The reader's process stood in for: the protocol of `voice-reader.py`, its moments held or broken by files in the room.
NARRATOR = """
import json
import os
import queue
import sys
import threading
import time

import numpy as np

room = os.path.dirname(os.environ["STOOD_IN_LOG"])
commands = queue.Queue()


def there(name):
    return os.path.exists(os.path.join(room, name))


def said(**entry):
    with open(os.environ["STOOD_IN_LOG"], "a") as log:
        log.write(json.dumps(entry) + "\\n")


def answer(sound=b"", **head):
    sys.stdout.buffer.write(json.dumps(head).encode() + b"\\n" + sound)
    sys.stdout.buffer.flush()


def read():
    for line in sys.stdin:
        commands.put(json.loads(line))

    os._exit(0)


threading.Thread(target=read, daemon=True).start()
lines, standing = {}, False

while True:
    try:
        command = commands.get(timeout=0.01)
    except queue.Empty:
        command = None

    if command is not None:
        said(narrator=command["do"], text=command.get("text"), passage=command.get("passage"))

        if command["do"] == "load":
            if there("reader-load-fail"):
                answer(did="failed", id=None, why="no card")
                os._exit(1)

            while there("reader-load-hold"):
                time.sleep(0.01)

            standing = True
            answer(did="ready")
        elif command["do"] == "park":
            standing = False
            answer(did="parked")
        elif command["do"] == "say":
            lines[command["id"]] = [command["text"], 0]
        else:
            lines.pop(command["id"], None)

    if not standing:
        continue

    for id, line in list(lines.items()):
        text, made = line

        if "die-first" in text or ("die-after" in text and made == 1):
            os._exit(1)

        if "held" in text and made == 1 and not there("release"):
            continue

        sound = np.full(22050, 0.25, dtype="<f4").tobytes()
        answer(sound, did="block", id=id, bytes=len(sound))
        line[1] += 1

        if line[1] == 2:
            answer(did="end", id=id)
            del lines[id]
"""

READING = """
[reading]
reference_words = "words"
temperature = 0.7
top_p = 0.7
breaths = false
gain_db = 0
"""

SUPERTONIC = """
import json
import os
import time

import numpy as np


def said(**entry):
    with open(os.environ["STOOD_IN_LOG"], "a") as log:
        log.write(json.dumps(entry) + "\\n")


class Processor:
    def validate_text(self, text):
        chars = sorted({c for c in text if "#" in c})
        return not chars, chars


class Model:
    def __init__(self):
        self.cfgs = {}
        self.text_processor = Processor()


class TTS:
    sample_rate = 44100

    def __init__(self, intra_op_num_threads=None, **asked):
        said(supertonic=intra_op_num_threads)
        self.model = Model()
        self.model_dir = "model"

    def get_voice_style(self, voice_name):
        return voice_name

    def synthesize(self, text, voice_style, lang, speed):
        if "#" in text:
            raise ValueError("Found 1 unsupported character(s): ['#']")

        card = getattr(self.model, "card", False)

        if card and os.path.exists("reader-full"):
            raise RuntimeError("BFCArena: Failed to allocate memory for requested buffer of size 1")

        said(read=text, card=card, speed=speed)

        if "wait" in text:
            while not os.path.exists(os.environ["STOOD_IN_RELEASE"]):
                time.sleep(0.01)

        if "hold1" in text:
            while not os.path.exists(os.environ["STOOD_IN_HOLD1"]):
                time.sleep(0.01)

        return np.full((1, 4410), 0.1, dtype=np.float32), np.array([0.1])
"""

SUPERTONIC_CONFIG = """
DP_ONNX_REL_PATH = "dp.onnx"
TEXT_ENC_ONNX_REL_PATH = "text.onnx"
VECTOR_EST_ONNX_REL_PATH = "vector.onnx"
VOCODER_ONNX_REL_PATH = "vocoder.onnx"
"""

CORE = """
class Supertonic:
    card = True

    def __init__(self, cfgs, text_processor, *sessions):
        self.text_processor = text_processor
        self.sessions = sessions
"""

ONNXRUNTIME = """
import json
import os
import time


def said(**entry):
    with open(os.environ["STOOD_IN_LOG"], "a") as log:
        log.write(json.dumps(entry) + "\\n")


class SessionOptions:
    pass


class InferenceSession:
    def __init__(self, path, sess_options=None, providers=None):
        while os.path.exists("reader-hold"):
            said(held=path.name)
            time.sleep(0.01)

        self.name = path.name
        self.providers = [one if isinstance(one, str) else one[0] for one in providers]

        if os.path.exists("no-cuda"):
            self.providers = ["CPUExecutionProvider"]

        said(session=self.name, options=providers[0][1])

    def get_providers(self):
        return self.providers

    def __del__(self):
        said(gone=self.name)
"""

TORCH = """
import contextlib

float32, float16 = "float32", "float16"
inference_mode = contextlib.nullcontext


class cuda:
    @staticmethod
    def empty_cache():
        pass
"""

HUGGINGFACE_HUB = """
def snapshot_download(model, revision, cache_dir, local_files_only):
    assert local_files_only
    return f"{cache_dir}/{model}/{revision}"
"""

QWEN3_ASR = """
def resolve_language(code):
    if code == "xx":
        raise ValueError("Unsupported language: xx")

    return {"ko": "Korean"}[code]
"""

TRANSFORMERS = """
import json
import os

import numpy as np


def said(**entry):
    with open(os.environ["STOOD_IN_LOG"], "a") as log:
        log.write(json.dumps(entry) + "\\n")


# A token no byte and no count of samples takes.
PAD = 10**9


class Features(dict):
    def to(self, device, dtype):
        return self


class Tokenizer:
    # A token for each byte, so a text cut by tokens can be left with part of a character.

    def encode(self, text, add_special_tokens):
        return list(text.encode())

    def decode(self, ids):
        return bytes(ids).decode(errors="replace")


class AutoProcessor:
    tokenizer = Tokenizer()

    @classmethod
    def from_pretrained(cls, folder):
        return cls()

    def apply_chat_template(self, conversations, add_generation_prompt, tokenize):
        return ["".join(f"<turn {m['content'][0]['text']}>" for m in one if m["role"] == "system") or "<turn>"
                for one in conversations]

    def __call__(self, text, audio, sampling_rate, return_tensors, padding=False):
        # A token for each byte, every prompt padded on the left with a token that is no byte.
        rows = [list(one.encode()) for one in text]
        width = max(map(len, rows))

        return Features(input_ids=np.array([[PAD] * (width - len(row)) + row for row in rows]), prompt=text[0],
                        prompts=text, samples=len(audio[0]))

    def decode(self, new, return_format):
        if os.path.exists("hearer-says"):
            return [bytes(one for one in row if one < 256).decode() for row in new]

        texts = []

        for row in new:
            # Below 256 a token is a byte of a prefix; the one the model made is the count of the samples it heard.
            said = bytes(one for one in row if one < 256).decode()
            heard = next(one for one in row if one >= 256 and one != PAD)
            texts.append(f" {said} heard {heard} samples " if said else f" heard {heard} samples ")

        return texts


class Logits:
    def __init__(self, chances):
        self.chances = chances

    def float(self):
        return self

    def log_softmax(self, dim):
        return self.chances


class Answer:
    def __init__(self, chances):
        self.logits = [Logits(chances)]


class AutoModelForMultimodalLM:
    def __init__(self, dtype):
        self.device, self.dtype = "cpu", dtype

    @classmethod
    def from_pretrained(cls, folder, dtype):
        return cls(dtype)

    def to(self, device):
        said(hearer_moved=device)
        self.device = device

    def __call__(self, input_ids, prompt, prompts, samples):
        # The chances of an answer's tokens, all of its log probability on the last one.
        with open("hearer-says") as told:
            likelihood = json.load(told)["likelihood"][prompt.split("<asr_text>", 1)[1]]

        ids = input_ids[0]
        chances = np.zeros((len(ids), 256))
        chances[len(ids) - 2, ids[-1]] = likelihood

        return Answer(chances)

    def generate(self, input_ids, prompt, prompts, samples, max_new_tokens):
        if self.device == "cuda" and os.path.exists("hearer-full"):
            raise RuntimeError("CUDA out of memory")

        said(hearing=samples, on=self.device, dtype=self.dtype, prompt=prompt, prompts=prompts, most=max_new_tokens)

        if os.path.exists("hearer-says"):
            with open("hearer-says") as told:
                says = json.load(told)

            rows = [list(says["named" if "<turn Vocabulary:" in one else "plain"].encode()) for one in prompts]
            width = max(map(len, rows))

            return np.array([[*ids, *row, *[PAD] * (width - len(row))] for ids, row in zip(input_ids, rows)])

        return np.array([[*ids, samples] for ids in input_ids])
"""

PREDICTOR = """
import numpy as np


class RMVPE:
    def get_f0(self, x, filter_radius=0.03):
        return np.array([0.0, 200.0, 250.0, 0.0, 300.0])
"""

CONFIG = """
class Config:
    def __init__(self):
        self.device = "cuda"
        self.gpu_name = "stood-in"


def inference_config():
    return Config()
"""

CONVERTER = """
import fcntl
import json
import os
import time

import numpy as np
import soundfile as sf
from rvc.lib.predictors.f0 import RMVPE


def said(**entry):
    with open(os.environ["STOOD_IN_LOG"], "a") as log:
        log.write(json.dumps(entry) + "\\n")


def lock_free():
    handle = os.open(os.environ["STOOD_IN_LOCK"], os.O_RDWR | os.O_CREAT, 0o644)

    try:
        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except OSError:
        return False
    finally:
        os.close(handle)


class OutOfMemoryError(RuntimeError):
    pass


class Module:
    def __init__(self, name, card):
        self.name, self.card = name, card

    def to(self, device):
        if self.card:
            said(moved=self.name, to=device)


class VoiceConverter:
    def __init__(self, config=None):
        from rvc.configs.config import inference_config

        self.config = config if config is not None else inference_config()
        self.loaded = False
        self.hubert_model = self.net_g = self.vc = None

    def convert_audio(self, audio_input_path, audio_output_path, model_path, index_path, **asked):
        card = getattr(self.config, "device", "cpu") != "cpu"

        if card and os.path.exists("card-full"):
            raise OutOfMemoryError("CUDA out of memory")

        while card and not self.loaded and os.path.exists("load-hold"):
            said(loading=True)
            time.sleep(0.01)

        if not self.loaded:
            said(load=model_path, card=card)
            self.loaded = True
            self.hubert_model, self.net_g = Module("hubert", card), Module("net_g", card)
            pitch = type("Pitch", (), {})()
            pitch.model = type("Predictor", (), {})()
            pitch.model.model, pitch.model.mel_extractor = Module("rmvpe", card), Module("mel", card)
            self.vc = type("Pipeline", (), {"f0_models": {"rmvpe": pitch}})()

        if os.path.basename(audio_input_path) == "silence.wav":
            sf.write(audio_output_path, np.zeros(1, dtype=np.float32), 40000)
            return

        curve = RMVPE().get_f0(None).tolist()
        said(card=card, lock_free=lock_free(), index=os.path.realpath(index_path), curve=curve, **asked)
        # A tenth of a second of speech, a fifth of a second of silence before it and a tail below -40 dB after it.
        spoken = np.concatenate([np.zeros(8000), np.full(4000, 0.2), np.full(6000, 0.001)]).astype(np.float32)
        sf.write(audio_output_path, spoken, 40000)
        self.cleanup_model()

    def cleanup_model(self):
        self.loaded = False
"""

VOICE = """engine = "supertonic-rvc"
base_voice = "M1"
language = "en"
f0_median_hz = 210.5
index_rate = 0.6
protect = 0.33
"""

# The curve the stood-in pitch reader answers.
CURVE = [0.0, 200.0, 250.0, 0.0, 300.0]


def until(condition: callable, within: float = 5.0) -> bool:
    """Whether `condition` came true within `within` seconds, looked at as often as it may be."""
    deadline = time.monotonic() + within

    while time.monotonic() < deadline:
        if condition():
            return True

        time.sleep(0.01)

    return False


class Arbiter:
    """The node's card arbiter stood in for: the ticket routes of bmo-arbiter `docs/api.md`, 「Tickets」,
    answered as the test scripts them, every call recorded as (method, path, body).

    A ticket stands with its turn where `turn` gives it — a `rest` ticket only where `grants_rest` does
    too — and a held-open ask that finds the card free since grants what the flags now allow. `keep`
    answers the carrying-on question, `resting` says whether the stood-in arbiter keeps rests at all,
    and `fault` answers every call with that status instead."""

    def __init__(self) -> None:
        self.calls: list[tuple[str, str, dict]] = []
        self.turn = True
        self.keep = True
        self.resting = True
        self.grants_rest = True
        self.fault: int | None = None
        self.give_way: str | None = None
        self._held = threading.Event()
        self._tickets: dict[int, dict] = {}
        self._next = 1000
        self._lock = threading.Lock()
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self.port = self.server.server_address[1]
        # Polled often, so stopping it waits for no half a second.
        threading.Thread(target=self.server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True).start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def told_to_give_way(self, occupant: str) -> None:
        """The next held-open ask of a resting turn goes out now, saying the card is to be let go for
        `occupant`; once said, it is said."""
        self.give_way = occupant
        self._held.set()

    def _wait(self) -> None:
        self._held.wait(0.2)

    def _grantable(self, ticket: dict) -> bool:
        return self.turn and not (ticket["rest"] and not self.grants_rest)

    def saw(self, method: str, path: str = "", **fields) -> dict | None:
        """The first recorded call of this method and path whose body holds these fields as given."""
        for called_method, called_path, body in self.calls:
            if called_method == method and called_path.startswith(path) \
                    and all(body.get(key) == value for key, value in fields.items()):
                return body

        return None

    def count(self, method: str, path: str = "", **fields) -> int:
        return sum(1 for call in self.calls
                   if call[0] == method and call[1].startswith(path)
                   and all(call[2].get(key) == value for key, value in fields.items()))

    def _said(self, ticket: dict) -> dict:
        said = {"id": ticket["id"], "turn": ticket["turn"], "resting": ticket["resting"]}

        if not ticket["turn"]:
            said["position"] = 1
            said["waitMs"] = 5000

        return said

    def _handler(self):
        arbiter = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *values) -> None:
                pass

            def _body(self) -> dict:
                size = int(self.headers.get("Content-Length") or 0)

                return json.loads(self.rfile.read(size)) if size else {}

            def _say(self, status: int, said: dict) -> None:
                raw = json.dumps(said).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()

                try:
                    self.wfile.write(raw)
                except BrokenPipeError:
                    # The asker went away mid-ask: its ticket is given back, as the real arbiter does.
                    pass

            def do_POST(self) -> None:
                body = self._body()
                arbiter.calls.append(("POST", self.path, body))

                if arbiter.fault is not None:
                    return self._say(arbiter.fault, {"code": "fault", "error": "the arbiter faults"})

                if self.path != "/tickets":
                    return self._say(404, {"code": "not-found", "error": "no such route"})

                rest = bool(body.get("rest"))

                with arbiter._lock:
                    ticket = {"id": arbiter._next, "rest": rest, "turn": False, "resting": False}
                    arbiter._next += 1
                    arbiter._tickets[ticket["id"]] = ticket
                    granted = arbiter._grantable(ticket)
                    ticket["turn"] = granted
                    ticket["resting"] = granted and rest

                    return self._say(201 if granted else 202, arbiter._said(ticket))

            def do_GET(self) -> None:
                path, _, query = self.path.partition("?")
                asked = dict(pair.split("=", 1) for pair in query.split("&") if "=" in pair)
                arbiter.calls.append(("GET", path, asked))

                if not path.startswith("/tickets/"):
                    return self._say(404, {"code": "not-found", "error": "no such route"})

                with arbiter._lock:
                    ticket = arbiter._tickets.get(int(path.rsplit("/", 1)[1]))

                if ticket is None:
                    return self._say(404, {"code": "not-found", "error": "no such ticket"})

                if "nextWaitedMs" in asked:
                    with arbiter._lock:
                        if arbiter.keep and ticket["turn"]:
                            ticket["resting"] = False

                        said = arbiter._said(ticket)

                    said["keep"] = arbiter.keep

                    return self._say(200, said)

                if "waitMs" in asked:
                    arbiter._wait()

                    with arbiter._lock:
                        if ticket["id"] not in arbiter._tickets:
                            return self._say(404, {"code": "not-found", "error": "no such ticket"})

                        if not ticket["turn"] and arbiter._grantable(ticket):
                            ticket["turn"] = True
                            ticket["resting"] = ticket["rest"]

                        if arbiter.give_way is not None and ticket["resting"]:
                            for_ = arbiter.give_way
                            arbiter.give_way = None
                            arbiter._held.clear()
                            said = arbiter._said(ticket)
                            said.update({"giveWay": True, "giveWayFor": for_})
                        else:
                            said = arbiter._said(ticket)

                    return self._say(200, said)

                with arbiter._lock:
                    return self._say(200, arbiter._said(ticket))

            def do_PATCH(self) -> None:
                body = self._body()
                arbiter.calls.append(("PATCH", self.path, body))

                with arbiter._lock:
                    ticket = arbiter._tickets.get(int(self.path.rsplit("/", 1)[1]))

                    if ticket is None:
                        return self._say(404, {"code": "not-found", "error": "no such ticket"})

                    ticket["resting"] = arbiter.resting and ticket["turn"] and body.get("resting") is True

                    return self._say(200, arbiter._said(ticket))

            def do_DELETE(self) -> None:
                arbiter.calls.append(("DELETE", self.path, {}))

                with arbiter._lock:
                    arbiter._tickets.pop(int(self.path.rsplit("/", 1)[1]), None)

                self.send_response(204)
                self.end_headers()

        return Handler


class StreamedSoundTest(unittest.TestCase):
    RATE = 44_100
    BLOCK = 22_528

    def line(self) -> np.ndarray:
        """Silence, a voiced stretch, a faint high hiss and silence: a second and a half."""
        t = np.arange(self.RATE // 2) / self.RATE
        voiced = 0.3 * np.sin(2 * np.pi * 220 * t)
        hiss = 0.005 * np.sin(2 * np.pi * 6000 * t)

        return np.concatenate((np.zeros(self.RATE // 4), voiced, np.zeros(self.RATE // 4), hiss,
                               np.zeros(self.RATE // 4))).astype(np.float32)

    def through(self, made, sound: np.ndarray, block: int) -> np.ndarray:
        parts = [made.feed(sound[at:at + block]) for at in range(0, len(sound), block)]

        return np.concatenate([*parts, made.finish()])

    def speaker(self) -> effect.Speaker:
        made = effect.Speaker(self.RATE, filter="volume=0.5", delay_ms=0, gain_db=0, low_db=-42, high_db=-34, hold_ms=40)
        self.addCleanup(made.close)

        return made

    def test_the_effect_streams_as_it_makes_the_line_whole_and_leaves_what_is_not_speech(self) -> None:
        sound = self.line()

        blocks = self.through(self.speaker(), sound, self.BLOCK)
        whole = self.through(self.speaker(), sound, len(sound))

        self.assertEqual(len(blocks), len(sound))
        np.testing.assert_allclose(blocks, whole, atol=1e-6)
        voiced = slice(self.RATE * 3 // 8, self.RATE * 5 // 8)
        np.testing.assert_allclose(blocks[voiced], sound[voiced] * 0.5, atol=1e-4)
        hiss = slice(self.RATE, self.RATE * 3 // 2)
        np.testing.assert_array_equal(blocks[hiss], sound[hiss])

    def test_the_effect_drops_and_shifts_none_of_the_line(self) -> None:
        sound = np.random.default_rng(1).standard_normal(self.RATE).astype(np.float32) * 0.1
        made = effect.Speaker(self.RATE, filter="volume=0.5", delay_ms=0, gain_db=0, low_db=-90, high_db=-89,
                              hold_ms=40)
        self.addCleanup(made.close)

        blended = self.through(made, sound, self.BLOCK)

        # Past the fade in, every sample is the filter's own of the same moment.
        settled = slice(self.RATE // 10, None)
        np.testing.assert_allclose(blended[settled], sound[settled] * 0.5, atol=1e-4)

    def test_the_level_streams_as_it_makes_the_line_whole_and_holds_the_peaks(self) -> None:
        sound = self.line()
        sound[30_000:30_010] = 0.9

        blocks = self.through(level.Leveller(6, self.RATE), sound, 5_000)
        whole = self.through(level.Leveller(6, self.RATE), sound, len(sound))

        self.assertEqual(len(blocks), len(sound))
        np.testing.assert_allclose(blocks, whole, atol=1e-6)
        self.assertLessEqual(float(np.abs(blocks).max()), 10 ** (-2 / 20) + 1e-6)
        self.assertAlmostEqual(float(blocks[self.RATE // 2 + 25]), float(sound[self.RATE // 2 + 25]) * 10 ** 0.3,
                               places=4)


class LevelTest(unittest.TestCase):
    RATE = 48_000

    def speechlike(self, lufs: float, seconds: float = 3.0, peaks: float = 0.0) -> np.ndarray:
        """Noise swelling and falling as syllables do, at `lufs`, with a click every quarter second `peaks` dB over
        full scale where that is asked."""
        t = np.arange(int(seconds * self.RATE)) / self.RATE
        sound = np.random.default_rng(1).standard_normal(t.size) * (0.55 - 0.45 * np.cos(2 * np.pi * 4 * t))
        sound *= 10 ** ((lufs - self.loudness(sound)) / 20)

        if peaks:
            sound[::self.RATE // 4] = 10 ** (peaks / 20)

        return sound.astype(np.float32)

    def loudness(self, sound: np.ndarray) -> float:
        return pyloudnorm.Meter(self.RATE).integrated_loudness(sound.astype(np.float64))

    def assert_at_the_target(self, sound: np.ndarray) -> None:
        made = level.levelled(sound, self.RATE)

        self.assertEqual((made.shape, made.dtype), (sound.shape, np.float32))
        self.assertAlmostEqual(self.loudness(made), level.TARGET_LUFS, delta=0.5)
        self.assertLessEqual(float(np.max(np.abs(made))), float(np.float32(level.CEILING)))

    def test_a_quiet_piece_is_raised_and_a_loud_one_lowered_to_the_target(self) -> None:
        for lufs in (-30.0, -8.0):
            with self.subTest(lufs=lufs):
                self.assert_at_the_target(self.speechlike(lufs))

    def test_a_piece_with_tall_peaks_reaches_the_target_under_the_ceiling(self) -> None:
        sound = self.speechlike(-28.0, peaks=-6.0)

        self.assertGreater(float(np.max(np.abs(sound))) / float(np.sqrt(np.mean(sound ** 2))), 10)
        self.assert_at_the_target(sound)

    def test_silence_and_nothing_are_left_as_they_are(self) -> None:
        for sound in (np.zeros(self.RATE, np.float32), np.zeros(1, np.float32), np.zeros(0, np.float32)):
            np.testing.assert_array_equal(level.levelled(sound, self.RATE), sound)

    def test_a_piece_shorter_than_the_gating_block_is_raised_by_the_most_gain_at_most(self) -> None:
        sound = self.speechlike(-55.0)[:self.RATE // 5]
        made = level.levelled(sound, self.RATE)
        raised = 20 * np.log10(np.linalg.norm(made) / np.linalg.norm(sound))

        self.assertAlmostEqual(float(raised), level.MOST_GAIN_DB, delta=0.01)


class IntonationTest(unittest.TestCase):
    F0 = np.array([0.0, 220.0, 247.0, 262.0, 0.0, 294.0, 330.0, 0.0])

    def semitones(self, f0: np.ndarray) -> float:
        return float(np.std(12 * np.log2(f0[f0 > 0])))

    def test_a_factor_of_one_and_a_curve_with_no_voice_are_left_as_they_are(self) -> None:
        outside = np.array([0.0, 40.0, 1200.0])

        np.testing.assert_array_equal(intonation.widened(outside, 1.0), outside)
        np.testing.assert_array_equal(intonation.widened(np.zeros(4), 2.0), np.zeros(4))

    def test_the_voiced_frames_move_twice_as_far_and_the_unvoiced_stay(self) -> None:
        made = intonation.widened(self.F0, 2.0)

        self.assertAlmostEqual(self.semitones(made), 2 * self.semitones(self.F0))
        np.testing.assert_array_equal(made == 0, self.F0 == 0)
        self.assertAlmostEqual(float(np.median(made[made > 0])), float(np.median(self.F0[self.F0 > 0])), delta=1.0)

    def test_what_is_widened_past_applios_range_is_held_at_its_ends(self) -> None:
        made = intonation.widened(np.array([0.0, 60.0, 300.0, 1000.0]), 3.0)

        np.testing.assert_array_equal(made, [0.0, 50.0, 300.0, 1100.0])


class CardTurnTest(unittest.TestCase):
    """The card turn itself, driven against the stood-in arbiter with the lock a file of the test's own room."""

    def setUp(self) -> None:
        card_turn.AGAIN_S = 0.02
        self.room = Path(tempfile.mkdtemp())
        self.lock = self.room / ".gpu.lock"
        self.ready_calls: list[str] = []
        self.yield_calls: list[str] = []
        self.arbiter = Arbiter()
        self.turn = card_turn.CardTurn(
            "voice", self.lock, port=self.arbiter.port,
            on_ready=lambda: self.ready_calls.append("ready"),
            on_yield=lambda: self.yield_calls.append("yield"),
        )

    def tearDown(self) -> None:
        self.turn.forbid()
        self.arbiter.stop()
        shutil.rmtree(self.room)

    def lock_held(self) -> bool:
        handle = os.open(self.lock, os.O_RDWR | os.O_CREAT, 0o644)

        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)

            return False
        except OSError:
            return True
        finally:
            os.close(handle)

    def test_a_line_takes_the_turn_and_the_lock_with_it(self) -> None:
        self.turn.want(0.0)

        self.assertTrue(until(self.turn.ready))
        self.assertTrue(self.lock_held())
        self.assertEqual(self.ready_calls, ["ready"])
        asked = self.arbiter.saw("POST", "/tickets", serviceName="voice")
        self.assertIsNotNone(asked)
        self.assertNotIn("need", asked)

    def test_an_empty_server_rests_with_its_ask_kept_open(self) -> None:
        self.turn.start()

        self.assertTrue(until(lambda: self.turn.state() == card_turn.RESTING))
        self.assertIsNone(self.arbiter.saw("POST", "/tickets", rest=True))
        self.assertIsNotNone(self.arbiter.saw("PATCH", "/tickets", resting=True))
        self.assertTrue(self.lock_held())

    def test_a_resting_turn_gives_way_when_the_card_is_asked_for(self) -> None:
        self.turn.want(0.0)
        self.assertTrue(until(self.turn.ready))
        self.turn.rest()
        self.assertTrue(until(lambda: self.turn.state() == card_turn.RESTING))
        self.arbiter.grants_rest = False

        self.arbiter.told_to_give_way("comfyui")

        self.assertTrue(until(lambda: self.yield_calls == ["yield"]))
        self.assertTrue(until(lambda: not self.lock_held()))
        self.assertTrue(until(lambda: self.arbiter.saw("DELETE", "/tickets") is not None))
        self.assertTrue(until(lambda: self.arbiter.saw("POST", "/tickets", rest=True) is not None))

    def test_a_turn_that_gave_way_comes_back_to_the_seat(self) -> None:
        self.turn.want(0.0)
        self.assertTrue(until(self.turn.ready))
        self.turn.rest()
        self.arbiter.grants_rest = False
        self.arbiter.told_to_give_way("comfyui")
        self.assertTrue(until(lambda: not self.lock_held()))

        self.arbiter.grants_rest = True

        self.assertTrue(until(self.turn.ready))
        self.assertEqual(self.ready_calls, ["ready", "ready"])
        self.assertTrue(self.lock_held())
        self.assertTrue(until(lambda: self.turn.state() == card_turn.RESTING))

    def test_no_arbiter_takes_the_lock_as_it_comes(self) -> None:
        self.arbiter.stop()

        self.turn.want(0.0)

        self.assertTrue(until(self.turn.ready))
        self.assertTrue(self.lock_held())
        self.assertEqual(self.ready_calls, ["ready"])
        self.assertTrue(self.turn.keep(0.0))
        self.turn.rest()
        self.assertEqual((self.turn.ready(), self.yield_calls), (True, []))

    def test_an_arbiter_that_faults_is_stayed_in_the_queue_for(self) -> None:
        self.arbiter.fault = 500

        self.turn.want(0.0)

        self.assertTrue(until(lambda: self.arbiter.count("POST") >= 2))
        self.assertFalse(self.lock_held())
        self.assertEqual(self.ready_calls, [])

    def test_a_kept_question_that_says_no_lets_the_card_go(self) -> None:
        self.turn.want(0.0)
        self.assertTrue(until(self.turn.ready))
        self.arbiter.keep = False
        self.arbiter.turn = False

        self.assertFalse(self.turn.keep(0.0))

        self.assertEqual(self.yield_calls, ["yield"])
        self.assertFalse(self.lock_held())
        self.assertIsNotNone(self.arbiter.saw("DELETE", "/tickets"))
        self.assertTrue(until(lambda: self.turn.state() == card_turn.ASKING))


    def loading_turn(self) -> threading.Event:
        """The turn's loading held on an event the test lets go, so the weights are on their way to the card."""
        release = threading.Event()
        self.turn.on_ready = lambda: (self.ready_calls.append("ready"), release.wait(5))
        self.addCleanup(release.set)

        return release

    def test_allowing_a_card_the_turn_already_holds_changes_nothing(self) -> None:
        self.turn.want(0.0)
        self.assertTrue(until(self.turn.ready))
        asked = self.arbiter.count("POST", "/tickets")

        self.turn.allow()

        self.assertTrue(self.turn.ready())
        self.assertEqual(self.yield_calls, [])
        self.assertEqual(self.ready_calls, ["ready"])
        self.assertEqual(self.arbiter.count("POST", "/tickets"), asked)
        self.assertTrue(self.lock_held())

    def test_allowing_a_card_the_turn_is_loading_keeps_the_turn(self) -> None:
        release = self.loading_turn()
        self.turn.want(0.0)
        self.assertTrue(until(lambda: self.ready_calls == ["ready"]))

        self.turn.allow()
        release.set()

        self.assertTrue(until(self.turn.ready))
        self.assertEqual(self.yield_calls, [])
        self.assertEqual(self.ready_calls, ["ready"])
        self.assertTrue(self.lock_held())

    def test_a_rest_before_the_weights_load_still_loads_them(self) -> None:
        release = self.loading_turn()
        self.turn.want(0.0)
        self.assertTrue(until(lambda: self.ready_calls == ["ready"]))

        self.turn.rest()
        release.set()

        self.assertTrue(until(self.turn.ready))
        self.assertEqual(self.ready_calls, ["ready"])
        self.assertTrue(self.lock_held())

    def test_a_ban_is_answered_only_once_the_card_stands_empty(self) -> None:
        release = self.loading_turn()
        self.turn.want(0.0)
        self.assertTrue(until(lambda: self.ready_calls == ["ready"]))
        banned = threading.Thread(target=self.turn.forbid)
        banned.start()

        banned.join(0.3)
        self.assertTrue(banned.is_alive())
        release.set()
        banned.join(5)

        self.assertFalse(banned.is_alive())
        self.assertEqual(self.yield_calls, ["yield"])
        self.assertFalse(self.lock_held())
        self.assertEqual(self.turn.state(), card_turn.OFF)

    def card_turn_threads(self) -> bool:
        return any(thread.name == "card-turn" and thread.is_alive() for thread in threading.enumerate())

    def test_a_line_comes_while_the_turn_waits_for_the_rest_seat_and_asks_a_normal_ticket(self) -> None:
        self.arbiter.grants_rest = False
        self.turn.allow()
        self.assertTrue(until(lambda: self.arbiter.saw("POST", "/tickets", rest=True) is not None))

        self.turn.want(0.0)

        self.assertTrue(until(lambda: any(call[0] == "POST" and "rest" not in call[2] for call in self.arbiter.calls)))
        self.assertTrue(until(lambda: self.arbiter.count("DELETE", "/tickets") == 1))
        self.assertTrue(until(self.turn.ready))

    def test_a_ban_while_resting_is_not_undone_by_the_turns_older_thread(self) -> None:
        self.turn.want(0.0)
        self.assertTrue(until(self.turn.ready))
        self.turn.rest()
        self.assertTrue(until(lambda: self.turn.state() == card_turn.RESTING))
        asked = self.arbiter.count("POST", "/tickets")

        self.turn.forbid()

        self.assertFalse(self.lock_held())
        self.assertTrue(until(lambda: not self.card_turn_threads()))
        self.assertEqual(self.arbiter.count("POST", "/tickets"), asked)
        self.assertEqual(self.ready_calls, ["ready"])
        self.assertEqual(self.turn.state(), card_turn.OFF)

    def test_a_ban_while_waiting_for_the_seat_takes_no_lock_when_the_seat_is_granted_after(self) -> None:
        self.arbiter.grants_rest = False
        self.turn.allow()
        self.assertTrue(until(lambda: self.arbiter.saw("POST", "/tickets", rest=True) is not None))
        asked = self.arbiter.count("POST", "/tickets")

        self.turn.forbid()
        self.arbiter.grants_rest = True

        self.assertTrue(until(lambda: not self.card_turn_threads()))
        self.assertFalse(self.lock_held())
        self.assertEqual(self.arbiter.count("POST", "/tickets"), asked)
        self.assertEqual(self.ready_calls, [])
        self.assertEqual(self.turn.state(), card_turn.OFF)

    def test_a_line_asks_no_ticket_while_the_card_is_banned(self) -> None:
        self.turn.forbid()

        self.turn.want(0.0)

        self.assertEqual(self.arbiter.count("POST", "/tickets"), 0)
        self.assertEqual(self.turn.state(), card_turn.OFF)


def tables(reading: dict, effect: dict) -> str:
    """A voice's two tables, each field as given here where it is and as a whole voice has it otherwise; None leaves
    the field out."""
    whole = {
        "reading": {"reference_words": '"Good morning."', "temperature": "0.7", "top_p": "0.7", "breaths": "true",
                    "gain_db": "0"} | reading,
        "effect": {"filter": '"highpass=f=420"', "delay_ms": "5", "gain_db": "-3", "low_db": "-42", "high_db": "-34",
                   "hold_ms": "40"} | effect,
    }

    return "".join(f"[{name}]\n" + "".join(f"{field} = {value}\n" for field, value in fields.items() if value is not None)
                   for name, fields in whole.items())


class ServerCase(unittest.TestCase):
    """The server stood up on stand-ins in a folder of its own, and what the cases ask and read of it."""

    def setUp(self) -> None:
        self.servers: list[subprocess.Popen] = []
        self.arbiters: list[Arbiter] = []
        self.held_lock: int | None = None
        self.room = Path(tempfile.mkdtemp())
        self.voices = self.room / "voices"
        self.applio = self.room / "applio"
        self.log = self.room / "asked.jsonl"
        self.release = self.room / "release"
        self.lock = self.room / ".gpu.lock"
        self.write("stand-in/supertonic/__init__.py", SUPERTONIC)
        self.write("stand-in/supertonic/config.py", SUPERTONIC_CONFIG)
        self.write("stand-in/supertonic/core.py", CORE)
        self.write("stand-in/onnxruntime/__init__.py", ONNXRUNTIME)
        self.write("stand-in/torch/__init__.py", TORCH)
        self.write("stand-in/huggingface_hub/__init__.py", HUGGINGFACE_HUB)
        self.write("stand-in/transformers/__init__.py", TRANSFORMERS)
        self.write("stand-in/transformers/models/__init__.py", "")
        self.write("stand-in/transformers/models/qwen3_asr/__init__.py", "")
        self.write("stand-in/transformers/models/qwen3_asr/processing_qwen3_asr.py", QWEN3_ASR)
        self.write("stand-in/rvc/__init__.py", "")
        self.write("stand-in/rvc/infer/__init__.py", "")
        self.write("stand-in/rvc/infer/infer.py", CONVERTER)
        self.write("stand-in/rvc/configs/__init__.py", "")
        self.write("stand-in/rvc/configs/config.py", CONFIG)
        self.write("stand-in/rvc/lib/__init__.py", "")
        self.write("stand-in/rvc/lib/predictors/__init__.py", "")
        self.write("stand-in/rvc/lib/predictors/f0.py", PREDICTOR)
        self.applio.mkdir()
        self.install("tester")
        token = self.write("speech.token", f"{TOKEN}\n")
        token.chmod(0o600)

    def tearDown(self) -> None:
        self.take_down()

    def take_down(self) -> None:
        for process in self.servers:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            process.stderr.close()

        for arbiter in self.arbiters:
            arbiter.stop()

        if self.held_lock is not None:
            os.close(self.held_lock)

        shutil.rmtree(self.room)

    def start_reading(self, effect: str = "", gain_db: int = 0, **env: str) -> None:
        """The server with a reader, its one voice a reading one."""
        program = self.write("fish/.venv/bin/python", f"#!{sys.executable}\n{NARRATOR}")
        program.chmod(0o755)
        self.install("tester", READING.replace("gain_db = 0", f"gain_db = {gain_db}") + effect)
        self.write("voices/tester/reference.wav", "clip")
        self.start(reader=True, env={"BMO_READER_KEEP_S": "0.05"} | env)

    def narrated(self) -> list[str]:
        return [one["narrator"] for one in self.asked() if "narrator" in one]

    def seconds(self, sound: bytes) -> float:
        with sf.SoundFile(io.BytesIO(sound)) as stream:
            return len(stream) / stream.samplerate

    def start(self, arbiter: bool = True, lock_held: bool = False, turn: bool = True, grants_rest: bool = True,
              reader: bool = False, env: dict[str, str] | None = None) -> None:
        """The server stood up as the unit runs it, its arbiter the stood-in one where `arbiter` — which
        gives turns where `turn` — and its card lock held by another occupant from before the start where
        `lock_held`."""
        if arbiter:
            self.arbiter = Arbiter()
            self.arbiter.turn = turn
            self.arbiter.grants_rest = grants_rest
            self.arbiters.append(self.arbiter)
            port = str(self.arbiter.port)
        else:
            self.arbiter = None
            probe = socket.socket()
            probe.bind(("127.0.0.1", 0))
            port = str(probe.getsockname()[1])
            probe.close()

        if lock_held:
            self.held_lock = os.open(self.lock, os.O_RDWR | os.O_CREAT, 0o644)
            fcntl.flock(self.held_lock, fcntl.LOCK_EX)

        more, env = env or {}, {name: value for name, value in os.environ.items() if name != "CUDA_VISIBLE_DEVICES"}
        env.update(PYTHONPATH=str(self.room / "stand-in"), PYTHONDONTWRITEBYTECODE="1",
                   STOOD_IN_LOG=str(self.log), STOOD_IN_LOCK=str(self.lock),
                   STOOD_IN_RELEASE=str(self.release), STOOD_IN_HOLD1=str(self.room / "hold1"),
                   CARD_TURN_PORT=port, BMO_CARD_SERVICE="voice", HEARING_CACHE_DIR=str(self.room / "hearing"),
                   HEARING_MODEL="stood-in/hearing", HEARING_MODEL_REVISION="a-revision")
        env.update(more)
        given = ["--reader", str(self.room / "fish"), "--weights", str(self.room), "--compiled", str(self.room)]
        server = subprocess.Popen(
            [sys.executable, str(SERVER), "--voices", str(self.voices), "--applio", str(self.applio),
             "--token-file", str(self.room / "speech.token"), "--listen", "127.0.0.1", "--port", "0",
             "--gpu-lock", str(self.lock), *(given if reader else [])],
            env=env, stderr=subprocess.PIPE, text=True, start_new_session=True,
        )
        self.servers.append(server)
        self.lines: list[str] = []

        for line in server.stderr:
            self.lines.append(line.strip())
            found = re.search(r"serving on 127\.0\.0\.1:(\d+)", line)

            if found is not None:
                self.address = f"http://127.0.0.1:{found[1]}"
                break

            if server.poll() is not None:
                self.fail(f"the server did not start: {line}{server.stderr.read()}")

        if not hasattr(self, "address"):
            self.fail("the server never said where it serves")

        threading.Thread(target=self._read_journal, args=(server,), daemon=True).start()

    def _read_journal(self, server: subprocess.Popen) -> None:
        for line in server.stderr:
            self.lines.append(line.strip())

    def write(self, place: str, text: str) -> Path:
        path = self.room / place
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

        return path

    def install(self, name: str, more: str = "") -> None:
        self.write(f"voices/{name}/voice.toml", VOICE + more)
        self.write(f"voices/{name}/model.pth", "weights")
        self.write(f"voices/{name}/model.index", "index")

    def call(self, path: str, body: dict | None = None, token: str | None = TOKEN) -> tuple[int, str, bytes]:
        request = urllib.request.Request(f"{self.address}{path}",
                                         data=None if body is None else json.dumps(body).encode())

        if token is not None:
            request.add_header("Authorization", f"Bearer {token}")

        try:
            with urllib.request.urlopen(request) as answer:
                return answer.status, answer.headers["Content-Type"], answer.read()
        except urllib.error.HTTPError as refused:
            with refused:
                return refused.code, refused.headers["Content-Type"], refused.read()

    def speak(self, **asked) -> tuple[int, str, bytes]:
        body = {"model": "supertonic-rvc", "voice": "tester", "input": f"{ONE} {TWO}", "response_format": "opus"}

        return self.call("/v1/audio/speech", body | asked)

    def start_stream(self, input: str) -> http.client.HTTPConnection:
        """The line asked for, its answer not yet waited for: the request is sent and the connection left
        open, so a second line can be asked while the maker stands at the first's held piece."""
        connection = http.client.HTTPConnection("127.0.0.1", urllib.parse.urlparse(self.address).port)
        body = json.dumps({"model": "supertonic-rvc", "voice": "tester", "input": input,
                           "response_format": "opus"})
        connection.request("POST", "/v1/audio/speech", body, {"Authorization": f"Bearer {TOKEN}"})

        return connection

    def open_stream(self, input: str) -> tuple[http.client.HTTPConnection, http.client.HTTPResponse]:
        """The line asked for with its answer waited for up to its headers, to be read as it comes."""
        connection = self.start_stream(input)

        return connection, connection.getresponse()

    def asked(self) -> list[dict]:
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def loads(self) -> list[dict]:
        return [one for one in self.asked() if "load" in one]

    def converts(self) -> list[dict]:
        return [one for one in self.asked() if "index" in one]

    def reads(self) -> list[str]:
        return [one["read"] for one in self.asked() if one.get("read", "Ready.") != "Ready."]

    def read_on(self) -> list[tuple[str, bool]]:
        """Every read but the card reader's own warming, with whether it was made on the card."""
        return [(one["read"], one["card"]) for one in self.asked() if one.get("read", "Ready.") != "Ready."]

    def logged(self, key: str) -> list:
        return [one[key] for one in self.asked() if key in one]

    def moved(self) -> list[tuple[str, str]]:
        return [(one["moved"], one["to"]) for one in self.asked() if "moved" in one]

    def journalled(self, said: str) -> bool:
        return until(lambda: any(said in line for line in self.lines))

    def wait_turn(self, rests: int = 1) -> None:
        """Wait until the turn has its weights marked on the card, which it says by asking to rest. The card
        reader and hearer report standing from threads of their own, which may be before that."""
        self.assertTrue(until(lambda: self.arbiter.count("PATCH", "/tickets", resting=True) >= rests),
                        "the turn never settled on the card")

    def wait_reader(self) -> None:
        self.assertTrue(self.journalled("the card reader stands"), "the card reader never stood")
        self.wait_turn()

    def wait_hearer(self) -> None:
        self.assertTrue(self.journalled("the card hearer stands"), "the card hearer never stood")
        self.wait_turn()

    def assert_refused(self, answered: tuple[int, str, bytes], status: int, code: str) -> None:
        self.assertEqual((answered[0], json.loads(answered[2])["error"]["code"]), (status, code))

    def wait_card(self) -> None:
        """Wait until the server holds the card and its converter stands warmed on it, so the pieces of
        what is spoken next go to the card rather than to the processor."""
        self.assertTrue(until(lambda: any(one.get("card") for one in self.loads())),
                        "the server never took the card")

    def hear(self, sound: bytes, query: str = "?language=ko", token: str = TOKEN) -> tuple[int, dict]:
        request = urllib.request.Request(f"{self.address}/v1/audio/transcriptions{query}", data=sound,
                                         headers={"Content-Type": "audio/wav", "Authorization": f"Bearer {token}"})

        try:
            with urllib.request.urlopen(request) as answer:
                return answer.status, json.loads(answer.read())
        except urllib.error.HTTPError as refused:
            with refused:
                return refused.code, json.loads(refused.read())

    def spoken(self, seconds: float = 1.5, level: float = 0.2) -> bytes:
        """A stereo 48 kHz WAV of this length and level, so the server has to mix and resample it."""
        wav = io.BytesIO()
        sf.write(wav, np.full((int(48_000 * seconds), 2), level, dtype=np.float32), 48_000, format="WAV")

        return wav.getvalue()

    def hearings(self) -> list[tuple[int, str]]:
        """Every hearing but the card hearer's own warming, with the device it was made on."""
        return [(one["hearing"], one["on"]) for one in self.asked()
                if "hearing" in one and not (one["prompt"] == "<turn>" and one["hearing"] == 16_000)]


class StandingServerTest(ServerCase):
    """Cases that only ask of one server: it is started once, warmed on the card, and each case finds nothing yet
    recorded as asked of its stand-ins."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.standing = cls()
        ServerCase.setUp(cls.standing)
        cls.addClassCleanup(cls.standing.take_down)
        cls.standing.start()

        cls.standing.wait_reader()
        cls.standing.wait_hearer()

    def setUp(self) -> None:
        for name in ("room", "voices", "log", "address", "lines", "arbiter"):
            setattr(self, name, getattr(self.standing, name))

        self.log.write_text("")

    def tearDown(self) -> None:
        pass

    def test_a_call_without_the_token_is_refused(self) -> None:
        for token in (None, "another"):
            self.assert_refused(self.call("/v1/voices", token=token), 401, "unauthorized")
            self.assert_refused(self.call("/v1/audio/speech", {"model": "supertonic-rvc"}, token), 401,
                                "unauthorized")
            self.assert_refused(self.call("/v1/card", {"use": False}, token), 401, "unauthorized")

    def test_only_an_installed_voice_and_the_servers_own_model_are_spoken(self) -> None:
        self.assert_refused(self.speak(voice="nobody"), 404, "voice-not-installed")
        self.assert_refused(self.speak(voice="../voices/tester"), 404, "voice-not-installed")
        self.assert_refused(self.speak(model="fish-s2-pro"), 400, "unknown-model")
        self.assert_refused(self.speak(response_format="mp3"), 400, "unsupported-format")
        self.assert_refused(self.speak(input="A # sign."), 400, "unsayable-input")
        self.assertEqual((self.reads(), self.converts()), ([], []))

    def test_a_long_first_sentence_is_cut_at_its_comma_for_the_first_piece(self) -> None:
        self.assertEqual(self.speak(input="a" * 50 + ", " + "b" * 40 + ".")[0], 200)

        self.assertEqual(self.reads(), ["a" * 50 + ",", "b" * 40 + "."])

    def test_short_sentences_are_read_together(self) -> None:
        self.assertEqual(self.speak(input="One. Two!\nThree?")[0], 200)

        self.assertEqual(self.reads(), ["One. Two! Three?"])

    def test_the_first_piece_holds_60_characters_and_each_later_one_120(self) -> None:
        # Joined by a space: 60 then 120 characters, then a pair one past 120; the last line is one past 60.
        first, second = ["a" * 29 + ".", "b" * 28 + "."], ["c" * 59 + ".", "d" * 58 + "."]
        third, fourth = "e" * 60 + ".", "f" * 58 + "."

        self.assertEqual(self.speak(input=" ".join([*first, *second, third, fourth]))[0], 200)
        self.assertEqual(self.speak(input="g" * 29 + ". " + "h" * 29 + ".")[0], 200)

        self.assertEqual(self.reads(), [" ".join(first), " ".join(second), third, fourth,
                                        "g" * 29 + ".", "h" * 29 + "."])

    def test_a_sentence_too_long_to_read_whole_is_read_in_parts(self) -> None:
        self.assertEqual(self.speak(input="word " * 120)[0], 200)
        self.assertEqual(len(self.converts()), 5)

    def test_silence_is_heard_as_nothing(self) -> None:
        status, heard = self.hear(self.spoken(level=0.001))

        self.assertEqual((status, heard["text"], heard["seconds"]), (200, "", 1.5))
        self.assertEqual(self.hearings(), [])

    def test_what_cannot_be_heard_is_refused(self) -> None:
        for answered, status, code in (
            (self.hear(b"not a sound"), 400, "bad-request"),
            (self.hear(self.spoken(), "?language=xx"), 400, "bad-request"),
            (self.hear(self.spoken(), "?prompt=a"), 400, "bad-request"),
            (self.hear(self.spoken(), "?prefix=a"), 400, "bad-request"),
            (self.hear(self.spoken(), token="another"), 401, "unauthorized"),
        ):
            self.assertEqual((answered[0], answered[1]["error"]["code"]), (status, code))


class SpeakingTest(ServerCase):
    """Lines spoken: the voices read, the pieces a line is cut into and the sound streamed."""

    def test_a_line_is_a_chunked_48_khz_opus_with_each_piece_shifted_to_the_voices_pitch(self) -> None:
        self.start()
        self.wait_card()
        status, kind, sound = self.speak()

        self.assertEqual((status, kind), (200, "audio/ogg"), sound)

        with sf.SoundFile(io.BytesIO(sound)) as heard:
            self.assertEqual((heard.format, heard.subtype, heard.samplerate), ("OGG", "OPUS", 48_000))
            # Two pieces of a tenth of a second each cut of their silence, and the pause between them.
            self.assertAlmostEqual(len(heard) / heard.samplerate, 0.45, delta=0.03)

        self.assertEqual(self.loads(), [{"load": str((self.voices / "tester/model.pth").resolve()), "card": False},
                                        {"load": str((self.voices / "tester/model.pth").resolve()), "card": True}])
        first, second = self.converts()
        self.assertEqual(first, second)
        self.assertEqual(first, {
            "card": True, "lock_free": False, "index": str((self.voices / "tester/model.index").resolve()),
            "proposed_pitch": True, "proposed_pitch_threshold": 210.5, "index_rate": 0.6, "protect": 0.33,
            "f0_method": "rmvpe", "embedder_model": "contentvec", "curve": CURVE,
        })
        self.assertEqual({one["speed"] for one in self.asked() if "read" in one}, {1.05})

    def test_a_voice_is_read_at_its_speed_and_converted_with_its_intonation(self) -> None:
        shutil.rmtree(self.voices / "tester")
        self.install("tester", "speed = 1.2\nintonation = 2.0\n")
        self.start()
        self.wait_reader()

        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual(self.call("/v1/card", {"use": False})[0], 200)
        self.assertEqual(self.speak(input="Two.")[0], 200)

        self.assertEqual(self.read_on(), [("One.", True), ("Two.", False)])
        # The card reader's warming is among the reads.
        self.assertIn("Ready.", self.logged("read"))
        self.assertEqual(set(self.logged("speed")), {1.2})
        expected = intonation.widened(np.array(CURVE), 2.0).tolist()
        self.assertEqual(self.logged("curve"), [expected, expected])

    def test_a_voice_whose_speed_or_intonation_is_out_of_range_is_no_voice(self) -> None:
        refused = ("speed = 0.5", "speed = 2.5", "speed = nan", 'speed = "fast"', "intonation = 0",
                   "intonation = 3.5", "intonation = true")

        for at, line in enumerate(refused):
            self.install(f"refused{at}", f"{line}\n")

        self.install("widest", "speed = 2\nintonation = 3\n")
        self.start()

        self.assertEqual(json.loads(self.call("/v1/voices")[2]), {"voices": ["tester", "widest"]})

    def test_the_first_sound_arrives_while_a_later_sentence_is_still_being_made(self) -> None:
        self.start()
        self.wait_card()

        connection, answer = self.open_stream(f"{ONE} {TWO_HELD} {THREE}")
        heard = answer.read(1)
        self.assertTrue(until(lambda: any(HELD in one for one in self.reads())))

        self.assertTrue(heard, "no byte of the stream arrived while the second sentence was held")
        self.assertEqual(answer.headers["Content-Type"], "audio/ogg")
        self.assertEqual(answer.headers["Transfer-Encoding"], "chunked")
        timing = json.loads(answer.headers["Speech-Timing"])
        self.assertEqual(timing["device"], "card")
        for stage in ("queueMs", "readMs", "convertMs", "firstMs"):
            self.assertIsInstance(timing[stage], int)

        self.release.touch()
        rest = answer.read()
        connection.close()

        with sf.SoundFile(io.BytesIO(heard + rest)) as stream:
            # Three pieces of a tenth of a second and the two pauses between them.
            self.assertAlmostEqual(len(stream) / stream.samplerate, 0.8, delta=0.03)

    def test_the_models_are_read_once_whatever_the_lines(self) -> None:
        self.start()
        self.wait_card()

        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual(self.speak(input="Two.")[0], 200)

        self.assertEqual(len(self.loads()), 2)
        self.assertEqual([one["card"] for one in self.converts()], [True, True])

    def test_a_voice_with_whole_reading_and_effect_tables_is_spoken(self) -> None:
        self.install("tester", tables({"names": '[{written = "XY", latin = "Exwhy", address = true}]'}, {}))
        self.write("voices/tester/reference.wav", "clip")
        self.start()

        self.assertEqual(json.loads(self.call("/v1/voices")[2]), {"voices": ["tester"]})
        self.assertEqual(self.speak()[0], 200)

    def test_a_voice_whose_reading_or_effect_is_not_whole_and_in_range_is_no_voice(self) -> None:
        refused = [({name: value}, {}) for name, value in (
            ("reference_words", '" "'), ("temperature", "0.05"), ("temperature", "1.5"), ("temperature", "nan"),
            ("top_p", "0"), ("top_p", '"high"'), ("breaths", "1"), ("gain_db", "25"), ("gain_db", None))]
        refused += [({}, {name: value}) for name, value in (
            ("filter", '""'), ("delay_ms", "-1"), ("delay_ms", "501"), ("gain_db", "-25"), ("low_db", "-91"),
            ("high_db", "1"), ("low_db", "-30"), ("hold_ms", "inf"), ("hold_ms", None))]

        for at, (reading, effect) in enumerate(refused):
            self.install(f"refused{at}", tables(reading, effect))
            self.write(f"voices/refused{at}/reference.wav", "clip")

        for at, names in enumerate(('"XY"', '[{written = "XY"}]', '[{latin = "Exwhy"}]', '[{written = "XY", latin = ""}]',
                                    '[{written = "XY", latin = "Exwhy", address = 1}]'), len(refused)):
            self.install(f"refused{at}", tables({"names": names}, {}))
            self.write(f"voices/refused{at}/reference.wav", "clip")

        self.install("unclipped", tables({}, {}))
        self.start()

        self.assertEqual(json.loads(self.call("/v1/voices")[2]), {"voices": ["tester"]})

    def test_a_folder_put_among_the_voices_is_a_voice_from_then_on(self) -> None:
        self.start()

        self.assertEqual(json.loads(self.call("/v1/voices")[2]), {"voices": ["tester"]})

        self.install("second")
        self.install(".incoming-third")
        self.write("voices/unfinished/voice.toml", VOICE)

        self.assertEqual(json.loads(self.call("/v1/voices")[2]), {"voices": ["second", "tester"]})
        self.assertEqual(self.speak(voice="second")[0], 200)
        models = json.loads(self.call("/v1/models")[2])
        self.assertEqual([model["id"] for model in models["data"]], ["supertonic-rvc"])

    def test_two_lines_are_made_by_turns(self) -> None:
        self.start()

        # The first line's first piece is held until the second stands in the maker's queue, so what
        # follows is the maker's own ordering and not a race of the test's.
        first_connection = self.start_stream(f"{ONE_HELD1} {TWO_HELD} {THREE}")
        self.assertTrue(until(lambda: ONE_HELD1 in self.reads()))

        second_connection = self.start_stream(f"{alone('Alpha')} {alone('Beta')}")
        self.assertTrue(until(lambda: sum("line asked" in line for line in self.lines) == 2))
        (self.room / "hold1").touch()
        self.assertTrue(until(lambda: alone("Alpha") in self.reads()))
        self.release.touch()

        first_body = first_connection.getresponse().read()
        second_body = second_connection.getresponse().read()
        first_connection.close()
        second_connection.close()

        self.assertEqual(self.reads(), [ONE_HELD1, alone("Alpha"), TWO_HELD, alone("Beta"), THREE])

        with sf.SoundFile(io.BytesIO(first_body)) as stream:
            self.assertAlmostEqual(len(stream) / stream.samplerate, 0.8, delta=0.03)

        with sf.SoundFile(io.BytesIO(second_body)) as stream:
            self.assertAlmostEqual(len(stream) / stream.samplerate, 0.45, delta=0.03)

    def test_a_caller_that_goes_away_stops_the_making_of_the_line(self) -> None:
        self.start()

        connection, answer = self.open_stream(f"{ONE} {TWO} {alone('Three wait')}")
        self.assertTrue(answer.read(1))
        connection.close()

        self.assertTrue(until(lambda: any("line cut" in line for line in self.lines)))
        self.assertEqual(len(self.converts()), 2)

    def test_a_line_is_read_on_the_processor_while_the_reader_loads(self) -> None:
        hold = self.applio / "reader-hold"
        hold.touch()
        self.start()
        self.wait_card()
        self.assertTrue(until(lambda: self.logged("held")))

        self.assertEqual(self.speak(input="One.")[0], 200)
        hold.unlink()
        self.wait_reader()
        self.assertEqual(self.speak(input="Two.")[0], 200)

        self.assertEqual(self.read_on(), [("One.", False), ("Two.", True)])

    def test_a_line_asked_as_pcm_is_bare_24_khz_samples_from_its_first_piece_on(self) -> None:
        self.start()

        connection = http.client.HTTPConnection("127.0.0.1", urllib.parse.urlparse(self.address).port)
        body = json.dumps({"model": "supertonic-rvc", "voice": "tester", "input": f"{ONE} {TWO_HELD}",
                           "response_format": "pcm"})
        connection.request("POST", "/v1/audio/speech", body, {"Authorization": f"Bearer {TOKEN}"})
        answer = connection.getresponse()
        heard = answer.read(2)
        self.release.touch()
        heard += answer.read()
        connection.close()

        self.assertEqual((answer.status, answer.headers["Content-Type"]), (200, "audio/pcm"))
        self.assertIn("firstMs", json.loads(answer.headers["Speech-Timing"]))
        samples = np.frombuffer(heard, dtype="<i2")
        # Two pieces of a tenth of a second each and the pause between them.
        self.assertAlmostEqual(len(samples) / 24_000, 0.45, delta=0.03)
        # The converter's 0.2 comes out raised to the level every piece is brought to, at the ceiling.
        self.assertAlmostEqual(int(samples.max()) / 32767, level.CEILING, delta=0.03)


class ReadingVoiceTest(ServerCase):
    """Lines of a voice the reader speaks."""

    def test_a_reading_voice_is_one_stream_of_the_reader_once_it_stands(self) -> None:
        self.start_reading()
        self.assertTrue(self.journalled("the reader stands"))

        status, _, sound = self.speak(response_format="pcm")

        self.assertEqual((status, len(sound)), (200, 48_000))
        self.assertAlmostEqual(self.seconds(self.speak()[2]), 1.0, delta=0.03)
        self.assertEqual((self.reads(), self.converts()), ([], []))
        # The converter leaves the card for the reader, and hearing stays on it.
        self.assertTrue(until(lambda: ("net_g", "cpu") in self.moved()))
        self.assertEqual(self.hear(self.spoken())[1]["timings"]["device"], "card")

    def test_a_reading_voice_with_an_effect_and_a_gain_sends_the_whole_line(self) -> None:
        self.start_reading(effect='[effect]\nfilter = "volume=0.5"\ndelay_ms = 0\ngain_db = 0\nlow_db = -42\n'
                                  'high_db = -34\nhold_ms = 40\n', gain_db=-6)
        self.assertTrue(self.journalled("the reader stands"))

        status, _, sound = self.speak(response_format="pcm")

        self.assertEqual((status, len(sound)), (200, 48_000))
        # A steady offset is no speech, so the effect leaves it and the line's gain alone tells.
        self.assertAlmostEqual(np.frombuffer(sound, dtype="<i2")[12_000] / 32767, 0.25 * 10 ** (-6 / 20), places=2)

    def test_the_passage_of_a_line_reaches_the_reader(self) -> None:
        self.start_reading()
        self.assertTrue(self.journalled("the reader stands"))

        self.assertEqual(self.speak(passage="answer-1")[0], 200)

        self.assertEqual([one["passage"] for one in self.asked() if one.get("narrator") == "say"], ["answer-1"])

        for passage in ("", "p" * 65, 1):
            self.assert_refused(self.speak(passage=passage), 400, "bad-request")

    def test_a_live_line_before_the_reader_stands_is_spoken_at_once_without_it(self) -> None:
        (self.room / "reader-load-hold").touch()
        self.start_reading()
        self.assertTrue(until(lambda: "load" in self.narrated()))

        self.assertEqual(self.speak(input="One.", response_format="pcm")[0], 200)

        self.assertEqual(self.reads(), ["One."])
        self.assertNotIn("say", self.narrated())
        (self.room / "reader-load-hold").unlink()

    def test_a_recorded_line_waits_for_the_reader(self) -> None:
        (self.room / "reader-load-hold").touch()
        self.start_reading()
        connection = self.start_stream("One.")
        self.assertTrue(until(lambda: "load" in self.narrated()))

        (self.room / "reader-load-hold").unlink()
        sound = connection.getresponse().read()
        connection.close()

        self.assertAlmostEqual(self.seconds(sound), 1.0, delta=0.03)
        self.assertEqual(self.reads(), [])

    def test_a_recorded_line_waits_only_so_long_for_the_reader(self) -> None:
        (self.room / "reader-load-hold").touch()
        self.start_reading(BMO_READER_WAIT_S="0.2", BMO_READER_LOAD_WAIT_S="0.2")

        self.assertEqual(self.speak(input="One.")[0], 200)

        self.assertEqual(self.reads(), ["One."])
        (self.room / "reader-load-hold").unlink()

    def test_a_reader_that_cannot_load_is_tried_again_at_the_next_line(self) -> None:
        (self.room / "reader-load-fail").touch()
        self.start_reading()
        self.assertTrue(self.journalled("the reader has ended"))

        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual(self.reads(), ["One."])

        (self.room / "reader-load-fail").unlink()
        self.assertAlmostEqual(self.seconds(self.speak(input="Two.")[2]), 1.0, delta=0.03)
        self.assertEqual(self.reads(), ["One."])

    def test_a_reader_that_ends_leaves_the_next_line_working(self) -> None:
        self.start_reading()
        self.assertTrue(self.journalled("the reader stands"))

        self.assertEqual(self.speak(input="die-first.")[0], 200)
        self.assertEqual(self.reads(), ["die-first."])

        connection, answer = self.open_stream("die-after.")

        with self.assertRaises(http.client.IncompleteRead):
            answer.read()

        connection.close()
        self.assertAlmostEqual(self.seconds(self.speak(input="Two.")[2]), 1.0, delta=0.03)
        self.assertEqual(self.reads(), ["die-first."])

    def test_a_card_let_go_mid_line_parks_the_reader_and_the_line_goes_on_when_it_returns(self) -> None:
        self.start_reading()
        self.assertTrue(self.journalled("the reader stands"))
        connection, answer = self.open_stream("held.")

        self.arbiter.keep = False
        self.assertTrue(until(lambda: "park" in self.narrated()))
        self.arbiter.keep = True
        self.assertTrue(until(lambda: self.narrated().count("load") == 2))
        self.release.touch()
        sound = answer.read()
        connection.close()

        self.assertAlmostEqual(self.seconds(sound), 1.0, delta=0.03)
        self.assertEqual(self.narrated().count("say"), 1)

    def test_a_new_line_is_heard_while_a_long_one_is_still_being_read(self) -> None:
        self.start_reading()
        self.assertTrue(self.journalled("the reader stands"))
        long_connection, long_answer = self.open_stream("held.")
        begun = long_answer.read(1)
        self.assertTrue(begun)

        new_connection = self.start_stream("Two.")
        new_connection.sock.settimeout(5)
        new_sound = new_connection.getresponse().read()
        new_connection.close()

        self.assertFalse(self.release.exists())
        self.assertAlmostEqual(self.seconds(new_sound), 1.0, delta=0.03)
        self.release.touch()
        self.assertAlmostEqual(self.seconds(begun + long_answer.read()), 1.0, delta=0.03)
        long_connection.close()
        self.assertEqual(self.reads(), [])

    def test_a_caller_that_goes_away_drops_its_line_in_the_reader(self) -> None:
        self.start_reading()
        self.assertTrue(self.journalled("the reader stands"))
        connection, answer = self.open_stream("held.")
        self.assertTrue(answer.read(1))

        answer.close()
        connection.close()

        self.assertTrue(until(lambda: "drop" in self.narrated()))


class CardSpeechTest(ServerCase):
    """Lines as the card is held, refused, filled, given up and taken back."""

    def test_a_card_the_arbiter_will_not_hand_over_sends_the_pieces_to_the_processor(self) -> None:
        self.start(turn=False)

        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual([one["card"] for one in self.converts()], [False])

    def test_a_line_asks_a_normal_ticket_where_the_rest_seat_is_refused_and_then_uses_the_card(self) -> None:
        self.start(grants_rest=False)
        self.wait_card()
        self.assertTrue(until(lambda: self.arbiter.saw("PATCH", "/tickets", resting=True) is not None))
        self.arbiter.told_to_give_way("comfyui")
        self.assertTrue(until(lambda: self.arbiter.saw("POST", "/tickets", rest=True) is not None))
        posted = len([c for c in self.arbiter.calls if c[0] == "POST" and "rest" not in c[2]])

        # The read is held until the converter is back on the card the line asked for.
        connection = self.start_stream("One hold1.")
        self.assertTrue(until(lambda: ("mel", "cuda") in self.moved()), "the card was never used")
        (self.room / "hold1").touch()
        connection.getresponse().read()
        connection.close()

        self.assertEqual(len([c for c in self.arbiter.calls if c[0] == "POST" and "rest" not in c[2]]), posted + 1)
        self.assertEqual([one["card"] for one in self.converts()], [True])

    def test_a_card_another_occupant_holds_sends_the_line_to_the_processor(self) -> None:
        self.start(arbiter=False, lock_held=True)

        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual([one["card"] for one in self.converts()], [False])

    def test_a_card_out_of_memory_makes_that_piece_on_the_processor(self) -> None:
        self.start()
        self.wait_card()
        (self.applio / "card-full").touch()

        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual([(one["card"], one["lock_free"]) for one in self.converts()], [(False, False)])

    def test_a_card_let_go_mid_line_still_speaks_the_line_to_its_end(self) -> None:
        self.start()
        self.wait_card()

        connection = self.start_stream(f"{ONE_HELD1} {TWO_HELD} {THREE}")
        self.assertTrue(until(lambda: ONE_HELD1 in self.reads()))
        self.arbiter.keep = False
        self.arbiter.turn = False
        (self.room / "hold1").touch()
        self.assertTrue(until(lambda: sum(1 for c in self.arbiter.calls if c[0] == "GET" and "nextWaitedMs" in c[2]) >= 2))

        self.release.touch()
        answer = connection.getresponse()
        sound = answer.read()
        connection.close()

        self.assertEqual(answer.status, 200)
        self.assertEqual([one["card"] for one in self.converts()], [True, False, False])
        self.assertIsNotNone(self.arbiter.saw("DELETE", "/tickets"))

        with sf.SoundFile(io.BytesIO(sound)) as stream:
            self.assertAlmostEqual(len(stream) / stream.samplerate, 0.8, delta=0.03)

    def test_a_line_is_read_on_the_card_once_the_reader_stands(self) -> None:
        self.start()
        self.wait_reader()

        self.assertEqual(self.speak()[0], 200)

        self.assertEqual(self.read_on(), [(ONE, True), (TWO, True)])
        self.assertEqual(self.logged("session"), ["dp.onnx", "text.onnx", "vector.onnx", "vocoder.onnx"])
        self.assertEqual(self.logged("options")[0],
                         {"cudnn_conv_algo_search": "HEURISTIC", "arena_extend_strategy": "kSameAsRequested"})
        self.assertTrue(self.journalled("read on card 2"))

    def test_a_card_out_of_memory_reads_that_piece_on_the_processor(self) -> None:
        self.start()
        self.wait_reader()
        (self.applio / "reader-full").touch()

        self.assertEqual(self.speak(input="One.")[0], 200)

        self.assertEqual(self.read_on(), [("One.", False)])
        self.assertEqual([one["card"] for one in self.converts()], [True])

    def test_a_reader_the_card_does_not_take_is_dropped_and_said(self) -> None:
        (self.applio / "no-cuda").touch()
        self.start()

        self.assertTrue(self.journalled("the card reader did not stand up"))
        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual(self.read_on(), [("One.", False)])

    def test_a_banned_card_keeps_nothing_and_the_converter_comes_back_without_a_second_load(self) -> None:
        self.start()
        self.wait_reader()

        self.assertEqual(self.call("/v1/card", {"use": False})[0], 200)

        self.assertEqual(sorted(self.logged("gone")), sorted(self.logged("session")))
        self.assertEqual(self.moved(), [(name, "cpu") for name in ("hubert", "net_g", "rmvpe", "mel")])
        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual(self.read_on(), [("One.", False)])

        self.assertEqual(self.call("/v1/card", {"use": True})[0], 200)
        self.assertTrue(until(lambda: len(self.logged("session")) == 8))
        self.assertTrue(until(lambda: sum("the card reader stands" in line for line in self.lines) == 2))
        self.wait_turn(rests=2)
        self.assertEqual(self.speak(input="Two.")[0], 200)

        self.assertEqual(self.moved()[4:], [(name, "cuda") for name in ("hubert", "net_g", "rmvpe", "mel")])
        self.assertEqual([one["card"] for one in self.loads()].count(True), 1)
        self.assertEqual(self.read_on()[-1], ("Two.", True))
        self.assertTrue(self.converts()[-1]["card"])

    def test_a_card_let_go_while_the_reader_stands_up_keeps_nothing(self) -> None:
        hold = self.applio / "reader-hold"
        hold.touch()
        self.start()
        self.wait_card()
        self.assertTrue(until(lambda: self.logged("held")))
        ban = threading.Thread(target=self.call, args=("/v1/card", {"use": False}))
        ban.start()
        self.assertTrue(until(lambda: json.loads(self.call("/v1/card")[2]) == {"use": False}))

        hold.unlink()
        ban.join(5)

        self.assertFalse(ban.is_alive())
        said = [next(iter(one)) for one in self.asked() if {"session", "gone", "moved"} & set(one)]
        self.assertEqual(said, ["session"] * 4 + ["gone"] * 4 + ["moved"] * 4)

    def test_a_card_still_loading_is_waited_for_by_the_conversion(self) -> None:
        hold = self.applio / "load-hold"
        hold.touch()
        self.start()
        self.assertTrue(until(lambda: self.logged("loading")))

        connection = self.start_stream("One.")
        self.assertTrue(until(lambda: self.reads() == ["One."]))
        hold.unlink()
        answer = connection.getresponse()
        answer.read()
        connection.close()

        self.assertEqual([one["card"] for one in self.converts()], [True])
        timing = json.loads(answer.headers["Speech-Timing"])
        self.assertEqual((timing["readDevice"], timing["device"]), ("processor", "card"))

    def test_a_card_that_arrives_while_a_piece_is_read_converts_it(self) -> None:
        self.start(turn=False)

        connection = self.start_stream("One hold1.")
        self.assertTrue(until(lambda: self.reads() == ["One hold1."]))
        self.arbiter.turn = True
        self.wait_card()
        (self.room / "hold1").touch()
        connection.getresponse().read()
        connection.close()

        self.assertEqual([one["card"] for one in self.converts()], [True])

    def test_the_card_may_be_banned_and_allowed_again(self) -> None:
        self.start()

        self.assertEqual(json.loads(self.call("/v1/card")[2]), {"use": True})
        self.assertTrue(until(lambda: self.arbiter.saw("POST", "/tickets") is not None))

        self.assertEqual(json.loads(self.call("/v1/card", {"use": False})[2]), {"use": False})
        self.assertTrue(until(lambda: self.arbiter.saw("DELETE", "/tickets") is not None))
        self.assertEqual(self.speak(input="One.")[0], 200)
        self.assertEqual([one["card"] for one in self.converts()], [False])

        self.assertEqual(json.loads(self.call("/v1/card", {"use": True})[2]), {"use": True})
        self.assertTrue(until(lambda: self.arbiter.saw("POST", "/tickets", rest=True) is not None))


class HearingTest(ServerCase):
    """Utterances heard."""

    def test_an_utterance_is_heard_on_the_card(self) -> None:
        self.start()
        self.wait_hearer()

        status, heard = self.hear(self.spoken())

        self.assertEqual((status, heard["text"], heard["seconds"]), (200, "heard 24000 samples", 1.5), heard)
        self.assertEqual(heard["timings"]["device"], "card")
        self.assertIsInstance(heard["timings"]["hearMs"], int)
        said = [one for one in self.asked() if "hearing" in one][-1]
        self.assertEqual((said["prompt"], said["dtype"]), ("<turn>language Korean<asr_text>", "float16"))
        self.assertTrue(any("nextWaitedMs" in call[2] for call in self.arbiter.calls), "the turn was not asked")

        self.hear(self.spoken(seconds=31), "")
        said = [one for one in self.asked() if "hearing" in one][-1]
        self.assertEqual((said["prompt"], said["hearing"], said["most"]), ("<turn>", 496_000, 312))

    def test_an_utterance_is_heard_on_the_processor_once_the_card_is_given_up(self) -> None:
        self.start()
        self.wait_hearer()

        self.assertEqual(self.call("/v1/card", {"use": False})[0], 200)

        self.assertEqual(self.logged("hearer_moved"), ["cuda", "cpu"])
        self.assertEqual(self.hear(self.spoken())[1]["timings"]["device"], "processor")
        self.assertEqual(self.hearings(), [(24_000, "cpu")])

    def test_a_hearing_goes_on_from_its_prefix_but_its_last_tokens(self) -> None:
        self.start()
        self.wait_hearer()

        def heard(prefix: str) -> tuple[str, str]:
            answer = self.hear(self.spoken(), f"?{urllib.parse.urlencode({'language': 'ko', 'prefix': prefix})}")
            self.assertEqual(answer[0], 200, answer)
            said = [one for one in self.asked() if "hearing" in one][-1]

            return answer[1]["text"], said["prompt"].removeprefix("<turn>language Korean<asr_text>")

        self.assertEqual(heard("go on over there"), ("go on over  heard 24000 samples", "go on over "))
        # Five tokens off a byte tokenizer leave part of a character, which is cut with what was left of it.
        self.assertEqual(heard("ab\u00e9\u20ac\u20ac"), ("ab\u00e9 heard 24000 samples", "ab\u00e9"))
        self.assertEqual(heard("short"), ("heard 24000 samples", ""))

    def test_a_name_is_taken_only_where_the_sound_bears_it(self) -> None:
        self.start()
        self.wait_hearer()
        says = self.applio / "hearer-says"
        query = f"?{urllib.parse.urlencode({'language': 'ko', 'names': 'Bimo,Ahas'})}"

        def heard(plain: str, named: str, plainly: float = 0.0, namedly: float = 0.0) -> str:
            says.write_text(json.dumps({"plain": plain, "named": named,
                                        "likelihood": {plain: plainly, named: namedly}}))
            answer = self.hear(self.spoken(), query)
            self.assertEqual(answer[0], 200, answer)

            return answer[1]["text"]

        try:
            self.assertEqual(heard("Imo can you hear", "Bimo can you hear", -3.0, -8.0), "Bimo can you hear")
            self.assertEqual([one for one in self.asked() if "hearing" in one][-1]["prompts"], [
                "<turn>language Korean<asr_text>", "<turn Vocabulary: Bimo, Ahas.>language Korean<asr_text>"])
            self.assertEqual(heard("So then", "Bimo then", -3.0, -23.0), "So then")
            # A name brought nowhere leaves the other words of that answer unused.
            self.assertEqual(heard("go away", "come back"), "go away")
            self.assertEqual(heard("Bimo here", "Bimo there"), "Bimo here")
            # Names and nothing else are held to less.
            self.assertEqual(heard("So.", "Bimo, Ahas.", -3.0, -15.0), "So.")
            self.assertEqual(heard("Imo.", "Bimo.", -3.0, -10.0), "Bimo.")
            self.assertEqual(self.hear(self.spoken(), "?names=Bimo")[0], 400)

            def prompts(seconds: float, asked: str) -> list[str]:
                says.write_text(json.dumps({"plain": "on", "named": "on", "likelihood": {}}))
                self.assertEqual(self.hear(self.spoken(seconds=seconds), asked)[0], 200)

                return [one for one in self.asked() if "hearing" in one][-1]["prompts"]

            # The answer with the names goes on from no prefix.
            self.assertEqual(prompts(1.5, f"{query}&prefix=go+on+over+there"), [
                "<turn>language Korean<asr_text>go on over ",
                "<turn Vocabulary: Bimo, Ahas.>language Korean<asr_text>"])
            # A sound over the longest names are listened for in is heard without them.
            self.assertEqual(prompts(3.5, query), ["<turn>language Korean<asr_text>"])
        finally:
            says.unlink(missing_ok=True)

    def test_a_card_out_of_memory_hears_that_utterance_on_the_processor(self) -> None:
        self.start()
        self.wait_hearer()
        (self.applio / "hearer-full").touch()

        self.assertEqual(self.hear(self.spoken())[1]["timings"]["device"], "processor")

        (self.applio / "hearer-full").unlink()
        self.assertEqual(self.hear(self.spoken())[1]["timings"]["device"], "card")

    def test_a_hearing_brings_the_card_back_and_leaves_the_turn_resting(self) -> None:
        self.start(grants_rest=False)
        self.wait_hearer()
        self.assertTrue(until(lambda: self.arbiter.saw("PATCH", "/tickets", resting=True) is not None))
        self.arbiter.told_to_give_way("comfyui")
        self.assertTrue(until(lambda: self.arbiter.saw("POST", "/tickets", rest=True) is not None))
        rested = self.arbiter.count("PATCH", "/tickets", resting=True)

        self.assertEqual(self.hear(self.spoken())[0], 200)

        self.assertTrue(until(lambda: self.arbiter.count("PATCH", "/tickets", resting=True) > rested))


# The classes `tests/speech_server.rs` runs together, side by side with the other groups: each case stands in a folder,
# on ports and under a card lock of its own.
GROUPS = {
    "speaking": ("StandingServerTest", "SpeakingTest", "StreamedSoundTest", "LevelTest", "IntonationTest"),
    "reading": ("ReadingVoiceTest",),
    "card": ("CardTurnTest", "CardSpeechTest"),
    "hearing": ("HearingTest",),
}


if __name__ == "__main__":
    grouped = {name for group in GROUPS.values() for name in group}
    ungrouped = [name for name, one in list(globals().items())
                 if isinstance(one, type) and issubclass(one, unittest.TestCase) and name not in grouped
                 and unittest.defaultTestLoader.getTestCaseNames(one)]

    if ungrouped:
        sys.exit(f"in no group, so never run: {ungrouped}")

    named = sys.argv[1:] and [name for group in sys.argv[1:] for name in GROUPS[group]]
    unittest.main(argv=sys.argv[:1], defaultTest=named or None)
