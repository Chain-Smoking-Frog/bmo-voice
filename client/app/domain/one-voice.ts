import { BRIEFING_PAUSE_MS, isOld } from "./briefing";

import type { BriefingDesk, BriefingSound, DeskDeps, HeardBriefing, SoundHandlers } from "./briefing";

// One voice at a time in one browser, however many tabs it stands open in (docs/briefing-player.md). Each
// heard sound of a tab's desk takes the browser's one turn, a Web Lock, before it starts, and a tab that closes, or
// whose briefing stops, offers the ones nobody has heard yet to the others. A browser without Web Locks is given the
// desk alone.

// What the tabs tell each other: an offer of briefings under its own name, or that the telling tab can play some.
type Said = Offer | { free: true };

interface Offer {
  offer: string;
  left: HeardBriefing[];
  // Whether the offering tab stays open and awake, and so keeps the old ones, which would play in no tab unasked.
  stays: boolean;
}

/** What a desk shares with the browser's other tabs. */
export interface SharedBrowser {
  locks: Pick<LockManager, "request">;
  relay: (receive: (said: unknown) => void) => { post: (word: Said) => void; close: () => void };
  /** Calls back as the page goes for good; returns what stops it. */
  leaving: (gone: () => void) => () => void;
  /** Calls back as the browser freezes the page or keeps it for the back button, and as it runs again, each maybe more
   * than once; returns what stops it. */
  freezing: (freeze: () => void, thaw: () => void) => () => void;
  /** Whether the page is shown now. */
  visible: () => boolean;
  /** Calls back each time the reader comes to look at the page; returns what stops it. */
  showing: (shown: () => void) => () => void;
}

/** What a player taken off its page left waiting, for the one that comes back to the page to go on with. */
export interface LeftWaiting {
  // The offer the other tabs were made of it, by which the browser's log says what they took.
  offer: string;
  left: HeardBriefing[];
  // The account it was heard for.
  reader: string;
  at: number;
}

/** The page a player stands on, which stays as the player is taken off it and put back. */
export interface Page {
  /** The account signed in now; null where none is known, for which nothing is handed on. */
  reader: () => Promise<string | null>;
  leave: (left: LeftWaiting) => void;
  /** Calls back with what a player left here, once, whether it stands already or comes later. */
  follow: (take: (left: LeftWaiting) => void) => void;
}

const TURN = "bmo-one-voice";

// How long what a player left on its page is kept for the one that comes back.
export const LEFT_KEPT_MS = 30_000;

// How long a sound that has the turn may make no progress before it gives the turn up.
export const STILL_MS = 5_000;

// How long it may go without playing on, though its data comes, before it gives the turn up.
export const UNPLAYED_MS = 30_000;

// How often a sound that gave the turn up is read for its end, which a browser may not tell of a paused one.
export const END_READ_MS = 500;

function sharedBrowser(): SharedBrowser | null {
  if (!("locks" in navigator) || typeof BroadcastChannel === "undefined") return null;

  const visible = (): boolean => document.visibilityState === "visible";

  return {
    locks: navigator.locks,
    relay: (receive) => {
      const channel = new BroadcastChannel(TURN);

      channel.onmessage = (message: MessageEvent<unknown>) => receive(message.data);

      return { post: (word) => channel.postMessage(word), close: () => channel.close() };
    },
    leaving: (gone) => {
      const hidden = (event: PageTransitionEvent): void => {
        if (!event.persisted) gone();
      };

      window.addEventListener("pagehide", hidden);

      return () => window.removeEventListener("pagehide", hidden);
    },
    freezing: (freeze, thaw) => {
      const listening = new AbortController();
      const options = { signal: listening.signal };

      document.addEventListener("freeze", freeze, options);
      document.addEventListener("resume", thaw, options);
      window.addEventListener("pagehide", (event) => {
        if (event.persisted) freeze();
      }, options);
      window.addEventListener("pageshow", (event) => {
        if (event.persisted) thaw();
      }, options);

      return () => listening.abort();
    },
    visible,
    showing: (shown) => {
      const changed = (): void => {
        if (visible()) shown();
      };

      document.addEventListener("visibilitychange", changed);

      return () => document.removeEventListener("visibilitychange", changed);
    }
  };
}

export interface OneVoice {
  desk: BriefingDesk;
  close: () => void;
}

export function oneVoice(
  make: (deps: DeskDeps) => BriefingDesk,
  deps: DeskDeps,
  browser: SharedBrowser | null = sharedBrowser(),
  page: Page | null = null
): OneVoice {
  if (browser === null) {
    const alone = make(deps);
    const handOn = handingOn(page, alone, deps);

    return { desk: alone, close: () => void handOn(() => `${deps.tab}:0`) };
  }

  const turn = turnOf(browser, deps, () => desk.resume());
  let offers = 0;
  // Taken off its page, it takes nothing more, though it may still offer what waited.
  let closed = false;

  function offer(left: HeardBriefing[], stays: boolean): string {
    offers += 1;

    const name = `${deps.tab}:${offers}`;

    relay.post({ offer: name, left, stays });

    return name;
  }

  const desk = make({
    ...deps,
    sound: (src, on) => turn.sound((heeded) => deps.sound(src, heeded), on),
    pagePlaying: turn.pagePlaying,
    others: { offer, free: () => relay.post({ free: true }), askedAt: turn.askedAt }
  });
  const relay = browser.relay((said) => {
    if (closed) return;
    if (isFree(said)) desk.offerAgain();

    const offered = offerOf(said);

    for (const heard of offered?.left ?? []) {
      if (!(offered?.stays && isOld(heard, deps.now()))) void desk.hear(heard, offered?.offer);
    }
  });

  const handOn = handingOn(page, desk, deps);

  sayFree();

  let frozen = false;
  const stopFollowingFreeze = browser.freezing(
    () => {
      if (frozen) return;

      frozen = true;
      // Offered first, so the others have what waited here before they take the turn.
      desk.freeze();
      turn.freeze();
    },
    () => {
      if (!frozen) return;

      frozen = false;
      desk.thaw();
      turn.thaw();
      sayFree();
    }
  );

  const stopFollowingShown = browser.showing(() => {
    turn.shown();
    sayFree();
  });

  // Not open yet, hidden, or frozen, it may have come last for what a stopped tab still has waiting.
  function sayFree(): void {
    if (desk.isFree()) relay.post({ free: true });
  }

  function close(): void {
    closed = true;
    stay();
    stopFollowingFreeze();
    stopFollowingShown();
    void handOn((left) => offer(left, false)).then(() => relay.close());
  }

  const stay = browser.leaving(() => {
    const left = desk.left();

    // Closed first, so it no longer answers the tabs' claims that it has what it hands over.
    desk.close();

    if (left.length > 0) offer(left, false);

    relay.close();
  });

  return { desk, close };
}

// Takes up what a player left on the page, and answers what closes the desk and hands on what waits there: to the other
// tabs, by the offer `offered` makes, and to the next player on this page. Both only where the account the desk was made
// for is signed in still, as a page changes its login without loading again.
function handingOn(page: Page | null, desk: BriefingDesk, { now }: Pick<DeskDeps, "now">): (offered: (left: HeardBriefing[]) => string) => Promise<void> {
  const mine = page?.reader() ?? Promise.resolve(null);
  let closed = false;

  page?.follow(async ({ offer, left, reader, at }) => {
    if (reader !== (await mine) || closed || now() - at > LEFT_KEPT_MS) return;

    for (const heard of left) void desk.hear(heard, offer);
  });

  return async (offered) => {
    const left = desk.left();

    closed = true;
    desk.close();

    if (page === null || left.length === 0) return;

    const at = now();
    const reader = await mine;

    if (reader !== null && reader === (await page.reader())) page.leave({ offer: offered(left), left, reader, at });
  };
}

/** The briefings another tab offers; what does not read as one, as a tab of another build may say, is none. */
export function offerOf(said: unknown): Offer | null {
  if (typeof said !== "object" || said === null) return null;

  const { offer, left, stays } = said as Record<string, unknown>;

  return typeof offer === "string" && Array.isArray(left) ? { offer, left: left.filter(isHeard), stays: stays === true } : null;
}

function isFree(said: unknown): boolean {
  return typeof said === "object" && said !== null && "free" in said;
}

function isHeard(said: unknown): said is HeardBriefing {
  if (typeof said !== "object" || said === null) return false;

  const { id, chatId, messageId, at, title, speech, sounding } = said as Record<string, unknown>;

  return (
    typeof id === "number" &&
    typeof chatId === "number" &&
    (messageId === null || typeof messageId === "string") &&
    typeof at === "number" &&
    (title === null || typeof title === "string") &&
    typeof speech === "boolean" &&
    // A tab still on an older page tells none.
    (sounding === undefined || typeof sounding === "boolean")
  );
}

interface Turn {
  /** The sound made, heard only while it has the turn. */
  sound: (make: (on: SoundHandlers) => BriefingSound, on: SoundHandlers) => BriefingSound;
  /** Whether the page plays a sound of its own or this desk waits for the turn: either holds a briefing back. */
  pagePlaying: () => boolean;
  /** When this desk began to wait for the turn; none while it does not. */
  askedAt: () => number | null;
  /** Gives up the turn and any wait for it as the page freezes. */
  freeze: () => void;
  /** Asks again for the sound that gave its turn or its wait up. */
  thaw: () => void;
  /** Asks again for a sound that stood still though ready, as one of a hidden page may, now the page is shown. */
  shown: () => void;
}

// One desk's hold on the browser's turn. `resume` plays the briefing the desk holds back.
function turnOf(
  { locks, visible }: Pick<SharedBrowser, "locks" | "visible">,
  deps: Pick<DeskDeps, "pagePlaying" | "now" | "wait">,
  resume: () => void
): Turn {
  const { pagePlaying, now } = deps;
  let askedAt: number | null = null;
  // Whether the sound given the turn just now was asked for over the page's own sound, as a press asks.
  let overPage = false;
  // What gives back the turn of a briefing that is over, kept for a breath; its sound may be gone by then.
  let resting: (() => void) | null = null;
  // The sound made last, the only one that may play.
  let standing: Pick<Turn, "freeze" | "thaw" | "shown"> | null = null;

  async function rest(done: () => void): Promise<void> {
    resting = done;
    await deps.wait(BRIEFING_PAUSE_MS);

    if (resting === done) endRest();
  }

  function endRest(): void {
    resting?.();
    resting = null;
  }

  function sound(make: (on: SoundHandlers) => BriefingSound, on: SoundHandlers): BriefingSound {
    let request: { abort: AbortController; overPage: boolean } | null = null;
    let giveBack: (() => void) | null = null;
    let started = false;
    // Whether its end has been told, after which only a press plays it, from its beginning.
    let ended = false;
    // Why it gave its turn up to ask again by itself: it made no progress and waits for its data, or the page froze.
    let away: "still" | "frozen" | null = null;
    // When it last made progress in the turn it has, when it last played on in it or was given it, and whether it has
    // played on in it.
    let movedAt = 0;
    let playedAt = 0;
    let played = false;
    // Whether it has asked again on a shown page without playing on since, which it does once each time it is shown.
    let askedShown = false;

    const inner = make({
      ...on,
      playing: () => {
        if (inner.muted || giveBack !== null) on.playing();
        // Started past this one, as a media key starts it.
        else if (!inner.paused) wait();
      },
      // A browser tells a pause a moment after it was made, by when the sound may wait for the turn or play again.
      paused: () => {
        if (away !== null || request !== null || !inner.paused) return;

        leave();
        on.paused();
      },
      moved: (playedOn) => {
        movedAt = now();

        if (!playedOn) return;

        playedAt = movedAt;
        played = true;
        askedShown = false;
      },
      ready: () => {
        if (away === "still") comeBack();
      },
      // One that asks again by itself, or has, needs no press.
      thawed: () => {
        if (away !== null || request !== null) return;

        leave();
        on.thawed?.();
      },
      ended: end,
      failed: () => {
        away = null;
        leaveRested();
        on.failed();
      }
    });

    // A free turn comes within a moment, and a tab waits no longer than a breath behind its own last briefing.
    function endWait(): void {
      if (askedAt !== null && now() - askedAt > BRIEFING_PAUSE_MS) on.delayed?.();

      request = null;
      askedAt = null;
    }

    function leave(): void {
      if (request !== null) {
        request.abort.abort();
        endWait();
      }

      giveBack?.();
      giveBack = null;
    }

    // Whether all of it has played and its end was not told yet, as while it waited or was paused; playing it would
    // start it over.
    function endsNow(): boolean {
      return inner.atEnd && !ended;
    }

    function end(): void {
      ended = true;
      away = null;
      leaveRested();
      on.ended();
    }

    // Leaves as a briefing that is over does, with a breath before another tab's.
    function leaveRested(): void {
      if (giveBack !== null) void rest(giveBack);

      giveBack = null;
      leave();
    }

    // A press asks over the page's own sound; a sound coming back by itself does not.
    function wait(over = pagePlaying()): void {
      away = null;

      if (request === null) {
        ask(over);
      } else {
        request.overPage ||= over;
      }

      inner.pause();
      on.waits();
    }

    function ask(over: boolean): void {
      const mine = { abort: new AbortController(), overPage: over };

      request = mine;
      askedAt = now();
      locks.request(TURN, { signal: mine.abort.signal }, () => (request === mine ? new Promise<void>(take) : undefined)).catch(() => {
        if (request !== mine) return;

        leave();
        on.failed();
      });
    }

    function take(done: () => void): void {
      overPage = request?.overPage ?? false;
      endWait();
      giveBack = done;

      if (endsNow()) {
        end();

        return;
      }

      started = false;
      movedAt = now();
      playedAt = movedAt;
      played = false;
      resume();
      overPage = false;

      // The page's own sound came first, and the desk asks again once that stops.
      if (started) void watch(done);
      else leave();
    }

    // Cuts the sound off once it has stood still for a while, or has not played for longer, in the turn that `done`
    // gives back.
    async function watch(done: () => void): Promise<void> {
      const untilCut = (): number => Math.min(movedAt + STILL_MS, playedAt + UNPLAYED_MS) - now();

      for (let left = untilCut(); left > 0; left = untilCut()) {
        await deps.wait(left);

        if (giveBack !== done) return;
      }

      goAway("still");
      void awaitEnd();

      // A browser may call such a sound ready all along and never tell it again.
      if (away === null || !inner.ready) return;

      if (played) comeBack();
      else if (visible() && !askedShown) comeBackShown();
    }

    // All of it may have played while its data was not told complete, which ends it once that is known.
    async function awaitEnd(): Promise<void> {
      while (away === "still") {
        if (inner.atEnd) end();
        else await deps.wait(END_READ_MS);
      }
    }

    function goAway(why: "still" | "frozen"): void {
      away = why;
      inner.pause();
      leave();
      on.gaveWay();
    }

    standing = {
      freeze: () => {
        if (request !== null || !inner.paused) goAway("frozen");
      },
      thaw: () => {
        if (away === "frozen") comeBack();
      },
      shown: () => {
        askedShown = false;

        if (away === "still" && inner.ready) comeBackShown();
      }
    };

    function comeBackShown(): void {
      askedShown = true;
      comeBack();
    }

    function comeBack(): void {
      if (inner.atEnd) {
        end();
      } else if (inner.muted) {
        away = null;
        // Refused, it stays paused for a press.
        void inner.play().catch(() => undefined);
      } else {
        wait(false);
      }
    }

    return {
      get paused() {
        return inner.paused;
      },
      get muted() {
        return inner.muted;
      },
      set muted(silent) {
        inner.muted = silent;

        if (silent) leave();
        else if (!inner.paused && giveBack === null) wait();
      },
      get ready() {
        return inner.ready;
      },
      get atEnd() {
        return inner.atEnd;
      },
      play: async () => {
        if (endsNow()) {
          end();

          return;
        }

        if (!inner.muted && giveBack === null) {
          wait();

          // A press is over by the time the turn comes, so it is spent on the sound here, which starts nothing. A
          // browser may ask for one at any sound, so it is not left until one was refused.
          void inner.play().catch(() => undefined);
          inner.pause();

          throw new DOMException("another voice has the turn", "AbortError");
        }

        started = true;
        away = null;

        try {
          await inner.play();
        } catch (error) {
          // Any other end of it is told by the sound itself; by now it may be asking for a new turn.
          if ((error as { name?: unknown } | null)?.name === "NotAllowedError") leave();

          throw error;
        }
      },
      pause: () => inner.pause(),
      levels: (into) => inner.levels(into),
      position: () => inner.position(),
      release: () => {
        away = null;
        leaveRested();
        inner.release();
      }
    };
  }

  return {
    sound,
    pagePlaying: () => askedAt !== null || (!overPage && pagePlaying()),
    askedAt: () => askedAt,
    freeze: () => {
      endRest();
      standing?.freeze();
    },
    thaw: () => standing?.thaw(),
    shown: () => standing?.shown()
  };
}
