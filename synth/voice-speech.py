#!/usr/bin/env python
"""The speech server: a speech API in the shape of OpenAI's whose one model, `supertonic-rvc`, has Supertonic read a
line and an installed RVC v2 voice give it its timbre (docs/voice-plan.md, 「The speech server」).

Every request carries the server's bearer token:

- `POST /v1/audio/speech` `{model, voice, input, response_format?}`: the line whole, OGG/Opus at 48 kHz;
- `GET /v1/models`: the model;
- `GET /v1/voices`: the installed voices' names.

A voice is a folder under `--voices` holding `voice.toml`, `model.pth` and `model.index`, read at every request, so a
voice put there or replaced is spoken in from the next line on.

Each line is spoken by a process of its own, this file run with `--line`: it tries the node's card lock once, runs on
the card where it gets it and on the processor otherwise, and ends with the line, so nothing of the server stays on
the card between lines. It runs on the interpreter of the Applio checkout `--applio` names, inside that checkout.

usage: <applio>/.venv/bin/python voice-speech.py --voices <dir> --applio <dir> --token-file <file>
           --listen <address> --port <port> [--gpu-lock ~/.gpu.lock]
"""

import argparse
import fcntl
import hmac
import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import threading
import tomllib
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MODEL = "supertonic-rvc"
# The rate every line is answered at: OGG/Opus takes no 40 kHz, which many RVC voices are made at.
RATE = 48_000
# Where a line is cut into the sentences whose pitch is matched one by one, as they are read.
SENTENCE_END = re.compile(r"(?<=[.?!…])\s+|\n+")
SENTENCE_PAUSE = 0.25
# Supertonic reads a sentence whole and fails on one past about 70 seconds of sound, and it puts a pause of its own
# inside a sentence it splits itself, so a sentence past this is cut at its spaces before it gets there.
LONGEST_SENTENCE = 120
# What a converted sentence's silent start and end are cut at: this far below that sentence's own peak.
TRIM_BELOW_PEAK_DB = 40
# What a line's sound is kept under.
PEAK = 0.95
# A body is read whole into memory, so it is bounded before it is read.
MOST_BODY = 1024 * 1024
FIELDS = {"model", "voice", "input", "response_format"}
# What a line's process exits with where the card ran out of memory under it, and where the input cannot be said.
OUT_OF_CARD = 3
UNSAYABLE = 4


@dataclass(frozen=True)
class Voice:
    """One installed voice, as its folder declares it."""

    folder: Path
    base_voice: str
    language: str
    f0_median_hz: float
    index_rate: float
    protect: float


class Refused(Exception):
    def __init__(self, status: int, code: str, why: str) -> None:
        super().__init__(why)
        self.status = status
        self.code = code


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

    return Voice(folder, said["base_voice"], said["language"], float(said["f0_median_hz"]),
                 float(said["index_rate"]), float(said["protect"]))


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
            print(f"voice-speech: {folder.name} is no voice: {why}", file=sys.stderr, flush=True)
            continue

        names.append(folder.name)

    return names


def sentences(text: str) -> list[str]:
    return [piece
            for part in SENTENCE_END.split(text) if part.strip()
            for piece in textwrap.wrap(part.strip(), LONGEST_SENTENCE, break_on_hyphens=False)]


def take_card(path: Path) -> int | None:
    """The card lock, taken without waiting: its handle, or None where another occupant holds it or it cannot be
    opened."""
    try:
        handle = os.open(path, os.O_RDWR | os.O_CREAT, 0o644)
    except OSError:
        return None

    try:
        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        os.close(handle)
        return None

    return handle


class Unsayable(Exception):
    pass


def trimmed(audio):
    """The sentence with its silent start and end cut: whatever lies outside the first and the last sample above
    `TRIM_BELOW_PEAK_DB` under its peak."""
    import numpy as np

    loud = np.flatnonzero(np.abs(audio) >= np.max(np.abs(audio)) * 10 ** (-TRIM_BELOW_PEAK_DB / 20))

    return audio[loud[0]:loud[-1] + 1] if loud.size else audio


def read_and_convert(voice: Voice, text: str, out: Path) -> None:
    """The line read by Supertonic a sentence at a time, each shifted so its median pitch is the voice's and given the
    voice's timbre, cut of its silent start and end, then written whole into `out`."""
    import numpy as np
    import soundfile as sf
    import soxr
    from supertonic import TTS

    # Applio is a checkout and no installed package: it is imported, and finds its models, from the working folder.
    sys.path.insert(0, os.getcwd())
    from rvc.infer.infer import VoiceConverter

    class Kept(VoiceConverter):
        # `convert_audio` lets its models go after every file; this process keeps them for the line and ends with it.
        def cleanup_model(self) -> None:
            pass

    tts = TTS()
    style = tts.get_voice_style(voice_name=voice.base_voice)
    converter = Kept()
    pause = np.zeros(int(SENTENCE_PAUSE * RATE), dtype=np.float32)
    pieces = []

    with tempfile.TemporaryDirectory() as work:
        # Applio rewrites `trained` in an index's path to `added`, which a voice's name may hold.
        index = Path(work) / "voice.index"
        index.symlink_to(voice.folder / "model.index")

        for at, sentence in enumerate(sentences(text)):
            read, made = Path(work) / f"{at}.read.wav", Path(work) / f"{at}.wav"

            try:
                wav, _ = tts.synthesize(sentence, voice_style=style, lang=voice.language)
            except ValueError as why:
                raise Unsayable(str(why)) from None

            sf.write(read, wav.squeeze(), tts.sample_rate)
            converter.convert_audio(
                audio_input_path=str(read),
                audio_output_path=str(made),
                model_path=str(voice.folder / "model.pth"),
                index_path=str(index),
                # The semitones that bring this sentence's median f0 to the voice's own.
                proposed_pitch=True,
                proposed_pitch_threshold=voice.f0_median_hz,
                index_rate=voice.index_rate,
                protect=voice.protect,
                f0_method="rmvpe",
                embedder_model="contentvec",
            )
            audio, rate = sf.read(made, dtype="float32")

            if pieces:
                pieces.append(pause)

            pieces.append(trimmed(soxr.resample(audio, rate, RATE).astype(np.float32)))

    line = np.concatenate(pieces)
    peak = float(np.max(np.abs(line)))

    if peak > PEAK:
        line = line / peak * PEAK

    sf.write(out, line, RATE, format="OGG", subtype="OPUS")


def speak_line(args: argparse.Namespace) -> int:
    """One line's own process: what it speaks comes on standard input, never on the command line."""
    job = json.load(sys.stdin)
    card = None if job["processor"] else take_card(Path(args.gpu_lock).expanduser())

    # Before torch is imported, so a line without the card never opens it.
    if card is None:
        os.environ["CUDA_VISIBLE_DEVICES"] = ""

    try:
        read_and_convert(voice_at(Path(job["folder"])), job["input"], Path(job["out"]))
    except Unsayable as why:
        print(why, file=sys.stderr)
        return UNSAYABLE
    except Exception as failure:
        if card is not None and type(failure).__name__ == "OutOfMemoryError":
            return OUT_OF_CARD

        raise

    return 0


class Service:
    """What the server holds: where the voices and Applio stand, the token, and its one line at a time."""

    def __init__(self, args: argparse.Namespace, token: str) -> None:
        self.voices = Path(args.voices).resolve()
        self.applio = Path(args.applio).resolve()
        self.gpu_lock = args.gpu_lock
        self.token = token
        self.line = threading.Lock()

    def speak(self, voice: Voice, text: str) -> bytes:
        with self.line, tempfile.TemporaryDirectory() as work:
            out = Path(work) / "line.ogg"
            ran = self.run_line(voice, text, out, processor=False)

            if ran.returncode == OUT_OF_CARD:
                print("voice-speech: the card ran out of memory; the line goes to the processor",
                      file=sys.stderr, flush=True)
                ran = self.run_line(voice, text, out, processor=True)

            said = ran.stderr.strip().splitlines()
            last = said[-1] if said else f"the line's process exited {ran.returncode}"

            if ran.returncode == UNSAYABLE:
                raise Refused(400, "unsayable-input", last)

            if ran.returncode != 0:
                print(ran.stderr, file=sys.stderr, flush=True)
                raise Refused(500, "speaking-failed", f"speaking failed: {last}")

            return out.read_bytes()

    def run_line(self, voice: Voice, text: str, out: Path, processor: bool) -> subprocess.CompletedProcess:
        job = {"folder": str(voice.folder), "input": text, "out": str(out), "processor": processor}

        # Applio prints its progress on standard output, which says nothing a journal needs.
        return subprocess.run(
            [sys.executable, str(Path(__file__).resolve()), "--line", "--gpu-lock", self.gpu_lock],
            cwd=self.applio, input=json.dumps(job), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
        )

    def asked(self, request) -> tuple[Voice, str]:
        if not isinstance(request, dict) or set(request) - FIELDS:
            raise Refused(400, "bad-request", f"a request is a JSON object of {', '.join(sorted(FIELDS))}")

        for field in ("model", "voice", "input"):
            if not isinstance(request.get(field), str) or not request[field].strip():
                raise Refused(400, "bad-request", f"a request names its {field}")

        if request["model"] != MODEL:
            raise Refused(400, "unknown-model", f"there is no model {request['model']}; the model is {MODEL}")

        if request.get("response_format") not in (None, "opus"):
            raise Refused(400, "unsupported-format", "the speech server answers opus alone")

        return voice_named(self.voices, request["voice"]), request["input"]


def handler(service: Service):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *values) -> None:
            # A line's words are never logged; the path and the status are enough.
            print(f"voice-speech: {self.command} {self.path} {values[1] if len(values) > 1 else ''}",
                  file=sys.stderr, flush=True)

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
            else:
                self.refuse(Refused(404, "not-found", "GET /v1/models or /v1/voices, or POST /v1/audio/speech"))

        def do_POST(self) -> None:
            size = int(self.headers.get("Content-Length") or 0)

            if size <= 0 or size > MOST_BODY:
                # The unread body would stand in front of the next request on this connection.
                self.close_connection = True
                return self.refuse(Refused(400, "bad-request", f"a request body is JSON of at most {MOST_BODY} bytes"))

            # Read whole before anything is answered: a reply sent while the caller is still writing resets the
            # connection.
            raw = self.rfile.read(size)

            if not self.allowed():
                return

            if self.path != "/v1/audio/speech":
                return self.refuse(Refused(404, "not-found", "POST /v1/audio/speech"))

            try:
                try:
                    request = json.loads(raw)
                except ValueError:
                    raise Refused(400, "bad-request", "a request body is JSON") from None

                sound = service.speak(*service.asked(request))
            except Refused as refused:
                return self.refuse(refused)

            self.answer(200, sound, "audio/ogg")

    return Handler


def serve(args: argparse.Namespace) -> int:
    token_file = Path(args.token_file)

    if not token_file.is_file() or token_file.stat().st_mode & 0o777 != 0o600:
        print(f"voice-speech: the token file must exist and be 0600: {token_file}", file=sys.stderr)
        return 1

    token = token_file.read_text(encoding="utf-8").strip()

    if token == "":
        print(f"voice-speech: the token file is empty: {token_file}", file=sys.stderr)
        return 1

    server = ThreadingHTTPServer((args.listen, args.port), handler(Service(args, token)))
    host, port = server.server_address[:2]
    print(f"voice-speech: serving on {host}:{port} · voices {args.voices}", file=sys.stderr, flush=True)
    server.serve_forever()

    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--line", action="store_true")
    parser.add_argument("--voices")
    parser.add_argument("--applio")
    parser.add_argument("--token-file")
    parser.add_argument("--listen")
    parser.add_argument("--port", type=int)
    parser.add_argument("--gpu-lock", default="~/.gpu.lock")
    args = parser.parse_args()

    if args.line:
        return speak_line(args)

    if None in (args.voices, args.applio, args.token_file, args.listen, args.port):
        parser.error("the server takes --voices, --applio, --token-file, --listen and --port")

    return serve(args)


if __name__ == "__main__":
    raise SystemExit(main())
