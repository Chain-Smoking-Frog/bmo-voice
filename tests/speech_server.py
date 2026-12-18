"""The speech server (docs/voice-plan.md, 「The speech server」), run as it is deployed and asked over HTTP, with
Supertonic and Applio's converter stood in for by packages that write down what they were asked: a call without the
token is refused; only an installed voice and the server's own model are spoken; a line is answered as 48 kHz
OGG/Opus, each sentence shifted to the voice's pitch and the models loaded once; a folder put in the voices folder
is a voice from then on; and a line runs on the card only while its lock is free, going to the processor otherwise or
once the card runs out of memory.

Run on the Python tests' own interpreter, which carries numpy, soundfile and soxr (README.md, 「Tests」):
`tests/speech_server.rs` runs it.
"""

import fcntl
import io
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
import urllib.error
import urllib.request
from pathlib import Path

import soundfile as sf

SERVER = Path(__file__).resolve().parent.parent / "synth" / "voice-speech.py"
TOKEN = "a-speech-token"
# The rate the stand-in converter writes at, one OGG/Opus does not take.
CONVERTED_RATE = 40_000

SUPERTONIC = """
import numpy as np


class TTS:
    sample_rate = 44100

    def get_voice_style(self, voice_name):
        return voice_name

    def synthesize(self, text, voice_style, lang):
        if "#" in text:
            raise ValueError("Found 1 unsupported character(s): ['#']")
        return np.full((1, 4410), 0.1, dtype=np.float32), np.array([0.1])
"""

CONVERTER = """
import fcntl
import json
import os

import numpy as np
import soundfile as sf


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


class VoiceConverter:
    loaded = False

    def convert_audio(self, audio_input_path, audio_output_path, model_path, index_path, **asked):
        card = os.environ.get("CUDA_VISIBLE_DEVICES") != ""
        if card and os.path.exists("card-full"):
            raise OutOfMemoryError("CUDA out of memory")
        if not self.loaded:
            said(load=model_path)
            self.loaded = True
        said(card=card, lock_free=lock_free(), index=os.path.realpath(index_path), **asked)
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


class SpeechServer(unittest.TestCase):
    def setUp(self) -> None:
        self.room = Path(tempfile.mkdtemp())
        self.voices = self.room / "voices"
        self.applio = self.room / "applio"
        self.log = self.room / "asked.jsonl"
        self.lock = self.room / ".gpu.lock"
        self.write("stand-in/supertonic/__init__.py", SUPERTONIC)
        self.write("applio/rvc/__init__.py", "")
        self.write("applio/rvc/infer/__init__.py", "")
        self.write("applio/rvc/infer/infer.py", CONVERTER)
        self.install("tester")
        token = self.write("speech.token", f"{TOKEN}\n")
        token.chmod(0o600)

        env = {name: value for name, value in os.environ.items() if name != "CUDA_VISIBLE_DEVICES"}
        env.update(PYTHONPATH=str(self.room / "stand-in"), PYTHONDONTWRITEBYTECODE="1",
                   STOOD_IN_LOG=str(self.log), STOOD_IN_LOCK=str(self.lock))
        self.server = subprocess.Popen(
            [sys.executable, str(SERVER), "--voices", str(self.voices), "--applio", str(self.applio),
             "--token-file", str(token), "--listen", "127.0.0.1", "--port", "0", "--gpu-lock", str(self.lock)],
            env=env, stderr=subprocess.PIPE, text=True, start_new_session=True,
        )
        started = self.server.stderr.readline()
        found = re.search(r"serving on 127\.0\.0\.1:(\d+)", started)
        if found is None:
            self.fail(f"the server did not start: {started}{self.server.stderr.read()}")
        self.address = f"http://127.0.0.1:{found[1]}"

    def tearDown(self) -> None:
        os.killpg(self.server.pid, signal.SIGKILL)
        self.server.wait()
        self.server.stderr.close()
        shutil.rmtree(self.room)

    def write(self, place: str, text: str) -> Path:
        path = self.room / place
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def install(self, name: str) -> None:
        self.write(f"voices/{name}/voice.toml", VOICE)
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
        body = {"model": "supertonic-rvc", "voice": "tester", "input": "One. Two.", "response_format": "opus"}
        return self.call("/v1/audio/speech", body | asked)

    def asked(self) -> list[dict]:
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def assert_refused(self, answered: tuple[int, str, bytes], status: int, code: str) -> None:
        self.assertEqual((answered[0], json.loads(answered[2])["error"]["code"]), (status, code))

    def test_a_call_without_the_token_is_refused(self) -> None:
        for token in (None, "another"):
            self.assert_refused(self.call("/v1/voices", token=token), 401, "unauthorized")
            self.assert_refused(self.call("/v1/audio/speech", {"model": "supertonic-rvc"}, token), 401,
                                "unauthorized")

    def test_only_an_installed_voice_and_the_servers_own_model_are_spoken(self) -> None:
        self.assert_refused(self.speak(voice="nobody"), 404, "voice-not-installed")
        self.assert_refused(self.speak(voice="../voices/tester"), 404, "voice-not-installed")
        self.assert_refused(self.speak(model="fish-s2-pro"), 400, "unknown-model")
        self.assert_refused(self.speak(response_format="mp3"), 400, "unsupported-format")
        self.assert_refused(self.speak(input="A # sign."), 400, "unsayable-input")
        self.assertEqual(self.asked(), [])

    def test_a_line_is_48_khz_opus_with_each_sentence_shifted_to_the_voices_pitch(self) -> None:
        status, kind, sound = self.speak()

        self.assertEqual((status, kind), (200, "audio/ogg"), sound)
        with sf.SoundFile(io.BytesIO(sound)) as heard:
            self.assertEqual((heard.format, heard.subtype, heard.samplerate), ("OGG", "OPUS", 48_000))
            # Two sentences of a tenth of a second each cut of their silence, and the pause between them.
            self.assertAlmostEqual(len(heard) / heard.samplerate, 0.45, delta=0.03)
        load, first, second = self.asked()
        self.assertEqual(load, {"load": str((self.voices / "tester/model.pth").resolve())})
        self.assertEqual(first, second)
        self.assertEqual(first, {
            "card": True, "lock_free": False, "index": str((self.voices / "tester/model.index").resolve()),
            "proposed_pitch": True, "proposed_pitch_threshold": 210.5, "index_rate": 0.6, "protect": 0.33,
            "f0_method": "rmvpe", "embedder_model": "contentvec",
        })

    def test_a_sentence_too_long_to_read_whole_is_read_in_parts(self) -> None:
        status = self.speak(input="word " * 120)[0]

        self.assertEqual(status, 200)
        self.assertEqual(len(self.asked()[1:]), 5)

    def test_a_folder_put_among_the_voices_is_a_voice_from_then_on(self) -> None:
        self.assertEqual(json.loads(self.call("/v1/voices")[2]), {"voices": ["tester"]})

        self.install("second")
        self.install(".incoming-third")
        self.write("voices/unfinished/voice.toml", VOICE)

        self.assertEqual(json.loads(self.call("/v1/voices")[2]), {"voices": ["second", "tester"]})
        self.assertEqual(self.speak(voice="second")[0], 200)
        models = json.loads(self.call("/v1/models")[2])
        self.assertEqual([model["id"] for model in models["data"]], ["supertonic-rvc"])

    def test_a_card_another_occupant_holds_sends_the_line_to_the_processor(self) -> None:
        held = os.open(self.lock, os.O_RDWR | os.O_CREAT, 0o644)
        fcntl.flock(held, fcntl.LOCK_EX)
        try:
            status = self.speak(input="One.")[0]
        finally:
            os.close(held)

        self.assertEqual(status, 200)
        self.assertEqual([one["card"] for one in self.asked()[1:]], [False])

    def test_a_card_out_of_memory_hands_the_line_to_the_processor(self) -> None:
        (self.applio / "card-full").touch()

        status = self.speak(input="One.")[0]

        self.assertEqual(status, 200)
        self.assertEqual([(one["card"], one["lock_free"]) for one in self.asked()[1:]], [(False, True)])


if __name__ == "__main__":
    unittest.main()
