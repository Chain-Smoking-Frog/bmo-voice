#!/usr/bin/env python
"""The speech server's turn on the node's card (docs/voice-plan.md, 「How it holds the card」).

The node's card arbiter keeps the queue of occupants; this client asks the ticket routes it publishes
(bmo-arbiter `docs/api.md`, 「Tickets」) over the node's loopback, and takes the node's card lock itself
once a turn is given. It carries no code of the arbiter's: the contract it meets is the routes'.

The turn follows the server's work on a thread of its own, so no spoken line ever waits on the card:

- `want` says a line is in hand: a normal ticket is asked for and its answer held open until the turn
  comes; the lock is then taken and `on_ready` called, which puts the voice's weights on the card.
- `keep` is asked before every piece, with how long that piece has waited: kept, the turn carries on
  and the weights stay where they are; not kept, the card is let go — `on_yield` takes the weights off,
  then the lock is released and the ticket given back — and a new ticket is asked, standing by that
  piece's wait.
- `rest` says nothing is left to serve: the turn rests with its weights on the card and one ask after
  the ticket is kept open until the card is wanted by another. Told to give way, the card is let go as
  under `keep`, and a `rest: true` ticket asks for the seat back once the card stands free.
- `start`, at the server's own beginning, asks one normal ticket, and the turn rests once the weights stand,
  so the first line finds them already there.
- `forbid` empties the card and waits for it; `allow` comes back to the rest seat.

A ticket is never asked with a `need`: the master weighs it against the card's free memory and, finding
room there, would leave the holder beside it standing instead of stopping it (bmo-arbiter `src/master.rs`,
`yield_processes`).

Where nothing answers at the arbiter's address the node keeps no queue and the lock is taken as it comes.
An arbiter that answers with anything else is one whose queue is the only place to wait: the ask is made
again and the lock is never taken outside that queue.
"""

import fcntl
import http.client
import json
import os
import threading
import time
import urllib.error
import urllib.request
from dataclasses import dataclass
from pathlib import Path

# The port the node's card arbiter answers the ticket routes on (bmo-arbiter docs/api.md, 「Tickets」).
PORT = int(os.environ.get("CARD_TURN_PORT", "7439"))
# Longest an ask is held open before it is made again, the arbiter's own bound (「Handing on」).
HOLD_OPEN_S = 20.0
# Pause before an ask is made again where one came back early with nothing to act on.
AGAIN_S = 0.5

# The states of the turn: no card; a ticket asked and its turn waited for; the lock held with the
# weights on the card; the same with nothing left to serve; and a `rest: true` ticket waited for.
OFF, ASKING, HOLDING, RESTING, COMING = "off", "asking", "holding", "resting", "coming"


class Stale(Exception):
    """An answer that belongs to a generation of the turn since left: it is dropped, and a ticket it
    brought is given back."""


class ArbiterFault(Exception):
    """The arbiter answered, but not with a ticket: a status other than a ticket's `200`, `201` and
    `202`, an answer that cannot be read, or a connection that broke after it was taken. The node keeps
    a queue, so the turn keeps its place there and asks again."""


@dataclass(frozen=True)
class Answer:
    """What the arbiter said of a ticket: whether its turn is given, where it stands while it waits,
    whether it rests, and whom it is to let go for where it is told to."""

    turn: bool
    position: int | None = None
    wait_s: float | None = None
    give_way_for: str | None = None
    resting: bool = False


def ms(seconds: float) -> int:
    return round(max(0.0, seconds) * 1000)


def answer_of(body: dict) -> Answer:
    wait_ms = body.get("waitMs")

    return Answer(
        bool(body.get("turn")),
        body.get("position"),
        None if wait_ms is None else wait_ms / 1000,
        body.get("giveWayFor") if body.get("giveWay") else None,
        bool(body.get("resting")),
    )


class CardTurn:
    """One occupant's turn on the node's card, kept across the server's lines.

    `on_ready` is called with `card_lock` held once the turn is given and the lock taken, to put the
    weights on the card; `on_yield` is called with `card_lock` held before the lock is let go, to take
    them off again. Whoever works on the card holds `card_lock` across the work. It is taken before the turn
    is told as held, so whoever waits for it on a held turn is let through once the weights are there.

    `log` hears what the arbiter says that is worth a journal line."""

    def __init__(self, service: str, lock: Path | str, port: int = PORT, on_ready=None, on_yield=None,
                 log=lambda said: None) -> None:
        self.service = service
        self.lock_path = Path(lock).expanduser()
        self.base = f"http://127.0.0.1:{port}/tickets"
        self.on_ready = on_ready or (lambda: None)
        self.on_yield = on_yield or (lambda: None)
        self.log = log
        self.card_lock = threading.Lock()
        self._mutex = threading.Lock()
        self._leaving = threading.Lock()
        self._resting = threading.Lock()
        self._state = OFF
        self._ticket: int | None = None
        self._fd: int | None = None
        self._weights = False
        self._wanted = False
        self._waited_s = 0.0
        self._usable = True
        self._forbidden = False
        self._generation = 0

    # What the server's threads ask of the turn.

    def start(self) -> None:
        """The server's beginning: a normal ticket, so the first load is paid before any line and not by one."""
        self._go(ASKING)

    def want(self, waited_s: float = 0.0) -> None:
        """A line is in hand, waiting since `waited_s`: where the turn only waits for the rest seat, its
        `rest: true` ticket is given back and a normal one is asked, which the arbiter weighs against the
        other occupants; where the card is held or a normal ticket stands, nothing changes."""
        with self._mutex:
            self._wanted = True

            if self._state not in (COMING, OFF) or self._forbidden or not self._usable:
                return

        self._go(ASKING, waited_s=waited_s)

    def keep(self, next_waited_s: float) -> bool:
        """Whether the turn carries on to the piece that has waited `next_waited_s`: asked of the
        ticket, and the card let go and asked for again where the answer is not a plain keep."""
        with self._mutex:
            if self._state not in (HOLDING, RESTING):
                return False

            ticket = self._ticket

        # No arbiter keeps a queue here, so nobody else waits for the card.
        if ticket is None:
            return True

        try:
            answered = self._call("GET", f"{self.base}/{ticket}?nextWaitedMs={ms(next_waited_s)}")
        except ArbiterFault:
            # Anything but a plain keep — a fault, a gone ticket, no arbiter — lets the card go.
            answered = None

        kept = answered is not None and answered[0] == 200 and answered[1].get("keep") is True

        if kept:
            with self._mutex:
                if self._state == RESTING:
                    self._state = HOLDING
                    self._generation += 1

            return True

        self._give_way(ASKING, waited_s=next_waited_s)

        return False

    def rest(self) -> None:
        """Nothing is left to serve: the turn rests with its weights on the card, one ask kept open."""
        # One rest at a time: the taker of the turn and the maker may both find it held with nothing to serve.
        with self._resting:
            with self._mutex:
                self._wanted = False

                if self._state != HOLDING:
                    return

                ticket = self._ticket

            # Nor is there anyone to rest for: the card stays as it is.
            if ticket is None:
                return

            try:
                answered = self._call("PATCH", f"{self.base}/{ticket}", {"resting": True})
            except ArbiterFault:
                answered = None

            kept = answered is not None and answered[0] == 200 and answered[1].get("resting") is True

            if kept:
                self._go(RESTING)

        if not kept:
            # An arbiter that keeps no rests, or a ticket it no longer holds: let the card go.
            self._give_way(COMING)

    def ready(self) -> bool:
        """Whether the card may be worked on now: the turn held, the lock taken and the weights there."""
        with self._mutex:
            return self._weights and self._state in (HOLDING, RESTING)

    def held(self) -> bool:
        """Whether the turn is held, its weights there or on their way."""
        with self._mutex:
            return self._state in (HOLDING, RESTING)

    def state(self) -> str:
        with self._mutex:
            return self._state

    def forbid(self) -> None:
        """The card is not to be used: whatever stands on it comes off and the turn gives back, and
        this waits until the card stands empty."""
        with self._mutex:
            self._forbidden = True

        self._give_way(OFF)

    def allow(self) -> None:
        """The card may be used again: come back to the rest seat."""
        with self._mutex:
            self._forbidden = False

            if not self._usable or self._state != OFF:
                return

        self._go(COMING)

    # The turn itself, on its thread.

    def _go(self, state: str, waited_s: float | None = None) -> None:
        """The turn moves to `state` under a new generation, its thread kept running where the state is
        one that waits; the thread of the generation before is left, and reads its answer as nothing."""
        with self._mutex:
            if state in (ASKING, COMING) and self._fd is not None:
                return

            if state == COMING and self._wanted:
                state = ASKING

            if state != OFF and self._forbidden:
                state = OFF

            give_back = self._ticket if state == ASKING and self._state == COMING else None

            if give_back is not None:
                self._ticket = None

            self._state = state

            if waited_s is not None:
                self._waited_s = waited_s

            self._generation += 1
            generation = self._generation

        if give_back is not None:
            try:
                self._call("DELETE", f"{self.base}/{give_back}")
            except ArbiterFault:
                pass

        if state in (ASKING, COMING, RESTING):
            threading.Thread(target=self._drive, args=(generation,), daemon=True, name="card-turn").start()

    def _give_way(self, state: str, waited_s: float = 0.0) -> None:
        """Everything comes off the card, the lock is let go and the ticket given back, in that order:
        the next in line has the card the moment the ticket is back. The turn then moves to `state`. A
        give-way already under way is waited for, so no caller returns before the card stands empty."""
        with self._leaving:
            with self._mutex:
                self._generation += 1
                ticket, fd = self._ticket, self._fd
                self._ticket = self._fd = None
                self._weights = False
                self._state = OFF

            if fd is not None:
                with self.card_lock:
                    self.on_yield()
                    fcntl.flock(fd, fcntl.LOCK_UN)
                    os.close(fd)

        if ticket is not None:
            # A ticket is given back as best it can be: the arbiter ends it when this asker leaves too.
            try:
                self._call("DELETE", f"{self.base}/{ticket}")
            except ArbiterFault:
                pass

        self._go(state, waited_s=waited_s)

    def _drive(self, generation: int) -> None:
        """The thread of one generation: it waits for the turn or for the rest seat, and while the turn
        rests keeps one ask open until the card is to be let go."""
        while True:
            with self._mutex:
                if generation != self._generation:
                    return

                state = self._state

            if state == ASKING:
                self._take_turn(generation, rest=False)
            elif state == COMING:
                self._take_turn(generation, rest=True)
            elif state == RESTING:
                if not self._watch(generation):
                    return
            else:
                return

    def _take_turn(self, generation: int, rest: bool) -> None:
        """The ticket asked after, or asked for, its answer held open until the turn comes: the lock
        taken and the weights put on where it does, the ask made again where it does not."""
        with self._mutex:
            waited_s = self._waited_s

        asked_at = time.monotonic()

        try:
            answered = self._ask(generation, rest=rest, waited_s=waited_s)
        except Stale:
            return
        except PermissionError as refused:
            self.log(f"card-turn: {refused}; the card is left alone")

            with self._mutex:
                if generation == self._generation:
                    self._usable = False
                    self._state = OFF
                    self._ticket = None

            return
        except ArbiterFault as fault:
            self.log(f"card-turn: {fault}; the turn is still waited for in the queue")
            time.sleep(AGAIN_S)

            return

        if answered is None:
            # Nothing answers at the arbiter's address: the node keeps no queue, and the lock is taken
            # as it comes.
            fd = self._try_lock()

            if fd is None:
                time.sleep(AGAIN_S)

                return

            self._hold(fd, generation)

            return

        if answered.turn:
            fd = self._try_lock()

            if fd is None:
                # Taken in the moment between by a process that asks for no turns: asked after again.
                time.sleep(AGAIN_S)

                return

            self._hold(fd, generation)

            return

        if time.monotonic() - asked_at < HOLD_OPEN_S - 0.05:
            time.sleep(AGAIN_S)

    def _hold(self, fd: int, generation: int) -> None:
        """The lock is taken: the turn is in use and its weights go on the card. A lock taken for a
        generation since left is let go again."""
        with self.card_lock:
            with self._mutex:
                if generation != self._generation:
                    fcntl.flock(fd, fcntl.LOCK_UN)
                    os.close(fd)

                    return

                self._fd = fd
                self._state = HOLDING

            self.on_ready()

            with self._mutex:
                self._weights = True
                still = self._state == HOLDING
                wanted = self._wanted

        # A turn taken with nothing left to serve rests at once, whether it was asked for a request or
        # only for the seat back.
        if still and not wanted:
            self.rest()

    def _watch(self, generation: int) -> bool:
        """The resting turn asked after with its answer held open until the card is to be let go: true
        where it still rests and is to be watched again."""
        with self._mutex:
            ticket = self._ticket

        asked_at = time.monotonic()

        try:
            answered = self._ask_after(ticket)
        except ArbiterFault:
            time.sleep(AGAIN_S)

            return True

        with self._mutex:
            if generation != self._generation:
                return False

        if answered is None or not answered.turn:
            # No arbiter, or a ticket it no longer holds: come back to the seat afresh.
            self._give_way(COMING)

            return False

        if answered.give_way_for is not None:
            self.log(f"card-turn: the card is let go for {answered.give_way_for}")
            self._give_way(COMING)

            return False

        if time.monotonic() - asked_at < HOLD_OPEN_S - 0.05:
            time.sleep(AGAIN_S)

        with self._mutex:
            return generation == self._generation and self._state == RESTING

    # The arbiter's routes.

    def _ask(self, generation: int, rest: bool, waited_s: float | None) -> Answer | None:
        """The ticket asked after where one stands, asked for where it does not, the answer held open
        until the turn comes; None where nothing answers at the arbiter's address."""
        with self._mutex:
            ticket = self._ticket

        if ticket is not None:
            answered = self._call("GET", f"{self.base}/{ticket}?waitMs={ms(HOLD_OPEN_S)}")

            if answered is not None and answered[0] != 404:
                return self._ticket_of(answered, generation)

            with self._mutex:
                if generation != self._generation:
                    raise Stale

                self._ticket = None

        body: dict = {"serviceName": self.service, "waitMs": ms(HOLD_OPEN_S)}

        if rest:
            body["rest"] = True

        if waited_s:
            body["waitedMs"] = ms(waited_s)

        return self._ticket_of(self._call("POST", self.base, body), generation)

    def _ask_after(self, ticket: int | None) -> Answer | None:
        """The standing ticket asked after with its answer held open until the turn is given or the
        turn is told to give way; None where no arbiter answers or the ticket is gone."""
        if ticket is None:
            return None

        answered = self._call("GET", f"{self.base}/{ticket}?waitMs={ms(HOLD_OPEN_S)}")

        if answered is None or answered[0] == 404:
            return None

        return answer_of(answered[1])

    def _ticket_of(self, answered: tuple[int, dict] | None, generation: int) -> Answer | None:
        if answered is None:
            return None

        status, body = answered

        if status in (403, 422) and body.get("code") == "no-place":
            raise PermissionError(body.get("error", f"{self.service} has no place among this node's occupants"))

        if status not in (200, 201, 202):
            code = body.get("code") or "no-ticket"
            raise ArbiterFault(f"the arbiter answered {status} {code}: {body.get('error', 'without a ticket')}")

        with self._mutex:
            if generation == self._generation:
                self._ticket = body.get("id")

                return answer_of(body)

            strange = body.get("id") is not None and body.get("id") != self._ticket

        if strange:
            try:
                self._call("DELETE", f"{self.base}/{body['id']}")
            except ArbiterFault:
                pass

        raise Stale

    def _call(self, method: str, url: str, body: dict | None = None) -> tuple[int, dict] | None:
        """One call of the arbiter, its answer waited for: the status and the JSON body, or None where
        the connection is refused, so nothing answers at the arbiter's address."""
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(url, data=data, method=method, headers={"content-type": "application/json"})

        try:
            with urllib.request.urlopen(request, timeout=HOLD_OPEN_S + 5) as answer:
                return answer.status, _json_of(answer.read())
        except urllib.error.HTTPError as refused:
            try:
                return refused.code, _json_of(refused.read() or b"{}")
            except ValueError:
                raise ArbiterFault(f"the arbiter answered {refused.code} with an answer that cannot be read") from None
        except urllib.error.URLError as why:
            if isinstance(why.reason, ConnectionRefusedError):
                return None

            raise ArbiterFault(f"the arbiter's answer broke: {why.reason}") from None
        except (OSError, http.client.HTTPException, ValueError) as why:
            raise ArbiterFault(f"the arbiter's answer broke: {type(why).__name__}") from None

    def _try_lock(self) -> int | None:
        """The card lock taken without waiting: its handle, or None where another occupant holds it."""
        try:
            fd = os.open(self.lock_path, os.O_RDWR | os.O_CREAT, 0o644)
        except OSError:
            return None

        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            os.close(fd)

            return None

        return fd


def _json_of(text: bytes) -> dict:
    if not text:
        return {}

    said = json.loads(text)

    if not isinstance(said, dict):
        raise ValueError("the arbiter answered with something that is not an object")

    return said
