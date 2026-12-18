#!/usr/bin/env python3
"""The voice as a tool (docs/voice-plan.md, 「The voice as a tool」): the encoder and the transcriber, each an
entry for the system, answered by running the file that does the work.

It runs on the system's `python3` and the standard library alone, from the voice tool's placed folder, where the
build places it with the two files it runs and the answer of the tool host's call protocol it answers through,
`tool_protocol.py`. Both run on the voice environment's interpreter (docs/voice-plan.md, 「The environments」).
"""

import json
import os
import subprocess
from pathlib import Path

import tool_protocol

HERE = Path(__file__).resolve().parent

# The voice environment where the process names none, under the call's home.
VOICE_ENVIRONMENT = "bmo-voice/.venv/bin/python"

# How much of a failed run's standard error an answer carries.
TAIL_LINES = 8


def interpreter(variable):
    """The interpreter the variable names, where the process holds it, else the voice environment's."""
    named = os.environ.get(variable)
    return named if named else str(Path.home() / VOICE_ENVIRONMENT)


def run(line, cwd=None):
    """One file run to its end, its output kept off this executable's own, which is the answer."""
    return subprocess.run(line, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True)


def failed(what, ran):
    tail = "\n".join(ran.stderr.strip().splitlines()[-TAIL_LINES:])
    return tool_protocol.failure(f"{what} exited {ran.returncode}" + (f": {tail}" if tail else ""))


def encoder(call):
    """A wav written out as OGG/Opus, in no line, since the card is not touched."""
    said = call.arguments
    line = [interpreter("BMO_VOICE_PYTHON"), str(HERE / "voice-encode.py"), "--from-wav", said["from_wav"], "--out", said["out"]]
    if said.get("wav"):
        line += ["--wav", said["wav"]]

    ran = run(line)
    if ran.returncode != 0:
        return failed("the encoder", ran)
    return tool_protocol.text(f"encoded into {said['out']}")


def transcriber(call):
    """Spoken files taken down in one language, each with what was heard, in the order given."""
    said = call.arguments
    ran = run([interpreter("BMO_ASR_PYTHON"), str(HERE / "voice-transcribe.py"), said["language"], *said["files"]])
    if ran.returncode != 0:
        return failed("the transcriber", ran)
    heard = [json.loads(line) for line in ran.stdout.splitlines() if line.strip()]
    return tool_protocol.structured({"heard": [{"file": one["file"], "heard": one["heard"]} for one in heard]})


if __name__ == "__main__":
    tool_protocol.answer({
        "voice/encoder": encoder,
        "voice/transcriber": transcriber,
    })
