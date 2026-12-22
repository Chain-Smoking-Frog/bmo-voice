"""The speech server's side of the reader (`voice-reader.py`): its process started, put on the card and taken off it,
and each line's sound handed to whoever asked for it."""

import json
import os
import queue
import subprocess
import threading
import time

# How long a load still under way is waited for when the card is to be left: coming back to the card takes a second or
# two, and a first load, which takes minutes, is ended instead.
LOAD_WAIT_S = float(os.environ.get("BMO_READER_LOAD_WAIT_S", "10"))
# How long the reader has to empty the card before its process is ended.
PARK_WAIT_S = float(os.environ.get("BMO_READER_PARK_WAIT_S", "30"))
# How often a waiting line looks whether it is still wanted.
POLL_S = 0.25

# Where the process stands: not running, loading onto the card, ready on it, leaving it, or parked off it.
GONE, LOADING, READY, PARKING, PARKED = "gone", "loading", "ready", "parking", "parked"


class Narration:
    """One line in the reader: what has come of it, in order: `("block", samples)`, then `("end", None)` or
    `("failed", why)`."""

    def __init__(self, id: int) -> None:
        self.id = id
        self.events: queue.Queue = queue.Queue()

    def take(self, unwanted) -> tuple[str, object] | None:
        """The next event, waited for; None once `unwanted`, asked every `POLL_S`, says the line is no longer waited
        for."""
        while True:
            try:
                return self.events.get(timeout=POLL_S)
            except queue.Empty:
                if unwanted():
                    return None


class Narrator:
    """The reader's process, one at a time. `on_ready` and `on_lost` are called on threads of their own once it stands
    on the card, and once it has ended."""

    def __init__(self, command: list[str], on_ready, on_lost, log) -> None:
        self.command = command
        self.on_ready = on_ready
        self.on_lost = on_lost
        self.log = log
        self.changed = threading.Condition(threading.RLock())
        self.state = GONE
        self.process: subprocess.Popen | None = None
        self.lines: dict[int, Narration] = {}
        self.asked = 0
        # How many times the process has ended or failed to start.
        self.losses = 0

    def ready(self) -> bool:
        with self.changed:
            return self.state == READY

    def holds_card(self) -> bool:
        with self.changed:
            return self.state in (LOADING, READY, PARKING)

    def load(self, voice: dict) -> None:
        """The reader started where none runs and told to stand on the card for `voice`; answered later."""
        with self.changed:
            if self.state in (LOADING, READY):
                return

            if self.state == GONE:
                try:
                    self.process = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
                except OSError as failure:
                    self.log(f"the reader did not start: {failure}")
                    self.losses += 1
                    self.changed.notify_all()
                    threading.Thread(target=self.on_lost, daemon=True).start()

                    return

                threading.Thread(target=self._listen, args=(self.process,), daemon=True, name="reader-answers").start()

            self.state = LOADING
            self._send({"do": "load", "voice": voice})

    def leave(self) -> None:
        """The card left, its lines kept in the reader; returns once nothing of it is on the card."""
        with self.changed:
            self.changed.wait_for(lambda: self.state != LOADING, LOAD_WAIT_S)

            if self.state == READY:
                self.state = PARKING
                self._send({"do": "park"})
                self.changed.wait_for(lambda: self.state != PARKING, PARK_WAIT_S)

            if self.state in (LOADING, PARKING):
                self.log("the reader did not leave the card in time, so it is ended")
                self._end()

    def say(self, text: str, voice: dict, passage: str | None) -> Narration | None:
        """The line given to the reader, None where it does not stand ready."""
        with self.changed:
            if self.state != READY:
                return None

            self.asked += 1
            line = Narration(self.asked)
            self.lines[line.id] = line
            self._send({"do": "say", "id": line.id, "text": text, "passage": passage, "voice": voice})

            return line

    def drop(self, line: Narration) -> None:
        with self.changed:
            if self.lines.pop(line.id, None) is not None:
                self._send({"do": "drop", "id": line.id})

    def _send(self, command: dict) -> None:
        try:
            self.process.stdin.write(json.dumps(command).encode() + b"\n")
            self.process.stdin.flush()
        except (OSError, ValueError):
            # The process has ended; its answers' end says so.
            pass

    def _end(self) -> None:
        self.process.kill()
        self.process.wait()
        self._lose(self.process)

    def _listen(self, process: subprocess.Popen) -> None:
        try:
            while said := process.stdout.readline():
                answer = json.loads(said)

                if answer["did"] == "block":
                    sound = process.stdout.read(answer["bytes"])

                    if len(sound) < answer["bytes"]:
                        break

                    self._hand(process, answer["id"], "block", sound)
                else:
                    self._heard(process, answer)
        except (OSError, ValueError, KeyError) as failure:
            self.log(f"the reader's answers broke: {type(failure).__name__}: {failure}")
            process.kill()

        process.wait()

        with self.changed:
            self._lose(process)

    def _heard(self, process: subprocess.Popen, answer: dict) -> None:
        with self.changed:
            if process is not self.process:
                return

            if answer["did"] == "ready" and self.state == LOADING:
                self.state = READY
                threading.Thread(target=self.on_ready, daemon=True).start()
            elif answer["did"] == "parked" and self.state == PARKING:
                self.state = PARKED
            elif answer["did"] == "failed" and answer["id"] is None:
                self.log(f"the reader could not stand up: {answer.get('why')}")

            self.changed.notify_all()

        if answer["did"] in ("end", "failed") and answer["id"] is not None:
            self._hand(process, answer["id"], answer["did"], answer.get("why"))

    def _hand(self, process: subprocess.Popen, id: int, did: str, what) -> None:
        with self.changed:
            line = self.lines.get(id) if process is self.process else None

            if line is not None and did != "block":
                del self.lines[id]

        if line is not None:
            line.events.put((did, what))

    def _lose(self, process: subprocess.Popen) -> None:
        """The process has ended: every line in it fails. Called with `changed` held."""
        if process is not self.process or self.state == GONE:
            return

        self.state = GONE
        self.losses += 1

        for line in self.lines.values():
            line.events.put(("failed", "the reader ended"))

        self.lines.clear()
        self.changed.notify_all()
        threading.Thread(target=self.on_lost, daemon=True).start()

    def wait_ready(self, losses: int, deadline: float, unwanted) -> bool:
        """Whether the reader stands ready by `deadline` (`time.monotonic`), given up on once `unwanted` says so or
        the reader was lost since `losses` was read."""
        with self.changed:
            while self.state != READY:
                if self.losses != losses or unwanted() or time.monotonic() >= deadline:
                    return False

                self.changed.wait(POLL_S)

            return True
