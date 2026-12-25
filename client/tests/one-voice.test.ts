import { describe, expect, test } from "bun:test";

import { BRIEFING_PAUSE_MS, BRIEFING_SETTLE_MS, BRIEFING_SHOWN_MS, BRIEFING_TRIAL_KEY, BriefingDesk, CLAIM_MS, claimWordOf, HEARD_KEPT, HEARD_KEPT_MS, keptHeard, TAKEN_MS, TALK_AWAY_MS, TALK_WAIT_MS } from "../app/domain/briefing";
import { END_READ_MS, LEFT_KEPT_MS, offerOf, oneVoice, STILL_MS, UNPLAYED_MS } from "../app/domain/one-voice";

import type { BriefingShown, BriefingSound, ClaimWord, DeskDeps, HeardBriefing, SoundHandlers } from "../app/domain/briefing";
import type { LeftWaiting, Page, SharedBrowser } from "../app/domain/one-voice";

// One voice at a time in one browser (docs/briefing-player.md): real desks stand as the tabs of
// a stand-in browser that shares the lock, the channels, the heard log and a clock the test moves.

const NOW = 1_800_000_000_000;

// How a sound's data comes: `flows` starts it and keeps it moving, `ready` is what the browser says of it meanwhile.
interface Coming {
  flows: boolean;
  ready: boolean;
}

// A sound that tells a pause a moment after it was made, as a browser's element does, and whose start waits for data.
class TabSound implements BriefingSound {
  paused = true;
  muted = false;
  started = 0;
  atEnd = false;
  flows: boolean;
  ready: boolean;
  // Whether it is still being made, which a page loads again as it thaws.
  grows = false;
  // Whether loading it fails.
  fails = false;
  private released = false;
  private begin: (() => void) | null = null;
  // How often it was loaded again, which drops a pause the browser has not told yet.
  private loads = 0;
  // Whether it was once played within a press, after which a browser that asks for one starts it at any time.
  private pressed = false;

  constructor(readonly id: string, private readonly on: SoundHandlers, private readonly at: Tab["at"], coming: Coming) {
    this.flows = coming.flows;
    this.ready = coming.ready;
  }

  async play(): Promise<void> {
    this.pressed ||= this.at.pressing;

    if (this.at.refuses || (this.at.needsPress && !this.pressed)) throw Object.assign(new Error("nobody pressed"), { name: "NotAllowedError" });

    this.paused = false;
    this.atEnd = false;
    await Promise.resolve();

    if (this.fails) this.on.failed();
    if (!this.paused && !this.flows && !this.fails) await new Promise<void>((begin) => (this.begin = begin));
    if (this.fails) throw Object.assign(new Error("no sound came"), { name: "NotSupportedError" });
    if (this.paused) throw Object.assign(new Error("cut short"), { name: "AbortError" });

    this.started += 1;
    this.on.playing();
  }

  pause(): void {
    if (this.paused) return;

    this.paused = true;
    this.begin?.();

    const { loads } = this;

    queueMicrotask(() => {
      if (!this.released && loads === this.loads) this.on.paused();
    });
  }

  move(): void {
    this.on.moved?.(true);
  }

  // More of its data comes, and none of it plays.
  trickle(): void {
    this.on.moved?.(false);
  }

  // Loading it fails, told by the sound itself and by a play still waiting for its data.
  fail(): void {
    this.fails = true;
    this.ready = false;
    this.on.failed();
    this.begin?.();
  }

  // Its page runs again: one begun and still being made is loaded again, which leaves it paused and tells no pause.
  thaw(): void {
    if (this.released || this.started === 0 || this.atEnd) return;
    if (this.grows) {
      this.paused = true;
      this.loads += 1;
    }
    if (this.paused) this.on.thawed?.();
  }

  // Its data stops coming.
  stall(): void {
    this.flows = false;
    this.ready = false;
  }

  // Its data, all of it played, is told complete, which a browser may tell as ready again or not at all.
  complete(told: boolean): void {
    this.atEnd = true;
    this.ready = true;
    this.flows = true;
    if (told) this.on.ready?.();
  }

  // Its data comes.
  arrive(): void {
    this.flows = true;
    this.ready = true;
    this.on.ready?.();
    this.begin?.();
  }

  end(): void {
    this.paused = true;
    this.atEnd = true;
    this.on.ended();
  }

  release(): void {
    this.released = true;
  }

  position(): null {
    return null;
  }

  levels(): boolean {
    return false;
  }
}

async function settled(): Promise<void> {
  for (let turn = 0; turn < 40; turn += 1) await Promise.resolve();
}

interface Tab {
  desk: BriefingDesk;
  sounds: TabSound[];
  shown: () => BriefingShown | null;
  // The briefings waiting behind the one standing, as the screens are told of them.
  queued: () => string[];
  // How many times the reader was told that a sound could not be played.
  failures: () => number;
  at: { rank: number; muted: boolean; page: boolean; refuses: boolean; needsPress: boolean; pressing: boolean; talk: boolean; talking: boolean; answersIn: number; deaf: boolean; slowest: number; coming: Coming };
  leave: () => void;
  // The console takes the player off the page, which stays.
  unmount: () => void;
  // The tab ends without a word, as one that crashed does.
  vanish: () => void;
  // `at.slowest` is the least the browser lets a wait of the tab take, as it slows a hidden one's.
  // The browser freezes the tab: its page is told, and then nothing of it runs until it thaws. A deaf one never hears
  // what the others said meanwhile.
  freeze: () => void;
  thaw: () => void;
  // The reader comes to look at the tab.
  show: () => void;
}

// A console's page as its players find it, with who is signed in.
function standInPage(): Page & { signIn: (reader: string | null) => void } {
  let signed: string | null = "7";
  let waiting: LeftWaiting | null = null;

  return {
    signIn: (reader) => (signed = reader),
    reader: async () => signed,
    leave: (left) => (waiting = left),
    follow: (take) => {
      const left = waiting;

      waiting = null;
      if (left !== null) take(left);
    }
  };
}

type Browser = ReturnType<typeof standInBrowser>;

function standInBrowser(locked = true) {
  let log: string | null = null;
  let keeps = true;
  const tabs: Tab[] = [];
  const claims = new Map<number, (word: ClaimWord) => void>();
  const relays = new Map<number, (said: unknown) => void>();
  let clock = NOW;
  let waits: { tab: number; at: number; go: () => void }[] = [];
  // What waits to run in each frozen tab.
  const frozen = new Map<number, (() => void)[]>();
  let last: Promise<unknown> = Promise.resolve();

  // Grants the lock to one at a time in the order asked, and never within the asking call.
  const locksOf = (tab: number) => ({
    request: (_name: string, options: LockOptions, granted: LockGrantedCallback<unknown>) => {
      const before = last;
      const run = (async () => {
        await before;
        options.signal?.throwIfAborted();
        await new Promise<void>((go) => runIn(tab, go));

        return await granted(null);
      })();

      last = run.catch(() => undefined);

      return run;
    }
  }) as SharedBrowser["locks"];

  function runIn(tab: number, act: () => void): void {
    const held = frozen.get(tab);

    if (held === undefined) act();
    else held.push(act);
  }

  function toOthers<Said>(all: Map<number, (said: Said) => void>, own: number, said: Said): void {
    for (const [tab, hear] of [...all]) {
      if (tab !== own && !(frozen.has(tab) && tabs[tab]?.at.deaf)) runIn(tab, () => hear(said));
    }
  }

  function open(talking = false, page: Page | null = null): Tab {
    const index = tabs.length;
    const at = { rank: Math.min(index, 2), muted: false, page: false, refuses: false, needsPress: false, pressing: false, talk: false, talking, answersIn: 0, deaf: false, slowest: 0, coming: { flows: true, ready: true } };
    const sounds: TabSound[] = [];
    let shown: BriefingShown | null = null;
    let queued: string[] = [];
    let failures = 0;
    let leave = (): void => undefined;
    let freezes = (): void => undefined;
    let thaws = (): void => undefined;
    let shows = (): void => undefined;
    const wait = (ms: number): Promise<void> => new Promise((go) => waits.push({ tab: index, at: clock + Math.max(ms, at.slowest), go }));
    const deps: DeskDeps = {
      t: (key: string) => key,
      shown: { read: () => shown, write: (next) => (shown = next) },
      queued: (keys) => (queued = keys),
      sound: (src, on) => {
        const sound = new TabSound(src, on, at, at.coming);

        sounds.push(sound);
        return sound;
      },
      src: String,
      players: () => [],
      pagePlaying: () => at.page,
      muted: () => at.muted,
      talking: () => at.talking,
      talkHeld: async () => {
        if (at.answersIn > 0) await wait(at.answersIn);

        return at.talk;
      },
      sounds: () => undefined,
      channel: (hear) => {
        claims.set(index, hear);

        return { post: (word) => toOthers(claims, index, word), close: () => void claims.delete(index) };
      },
      log: { has: (key) => key in keptHeard(log, clock), add: (key, at) => {
        if (keeps) log = JSON.stringify({ ...keptHeard(log, clock), [key]: at });
      } },
      tab: `tab-${index}`,
      // As the console ranks it: the tab that talks comes first.
      rank: () => (at.talking ? -1 : at.rank),
      now: () => clock,
      wait,
      failed: () => (failures += 1)
    };
    const shared: SharedBrowser = {
      locks: locksOf(index),
      relay: (receive) => {
        relays.set(index, receive);

        return { post: (word) => toOthers<unknown>(relays, index, word), close: () => void relays.delete(index) };
      },
      leaving: (gone) => {
        leave = gone;

        return () => undefined;
      },
      freezing: (freeze, thaw) => {
        freezes = freeze;
        thaws = thaw;

        return () => undefined;
      },
      visible: () => at.rank < 2,
      showing: (shown) => {
        shows = shown;

        return () => undefined;
      }
    };
    const { desk, close } = oneVoice((made) => new BriefingDesk(made), deps, locked ? shared : null, page);
    const tab: Tab = { desk, sounds, shown: () => shown, queued: () => queued, failures: () => failures, at, leave: () => leave(), unmount: close, vanish, freeze, thaw, show: () => shows() };

    function vanish(): void {
      frozen.set(index, []);
      claims.delete(index);
      relays.delete(index);
    }

    // Told twice, as a page kept for the back button is.
    function freeze(): void {
      frozen.set(index, []);
      freezes();
      freezes();
    }

    function thaw(): void {
      const held = frozen.get(index) ?? [];

      frozen.delete(index);
      for (let times = 0; times < 2; times += 1) {
        for (const sound of sounds) sound.thaw();
        thaws();
      }
      for (const act of held) act();
    }

    tabs.push(tab);
    return tab;
  }

  // Lets the time pass, each wait ending at its own moment and every sound whose data flows moving on until then.
  async function pass(ms: number): Promise<void> {
    const until = clock + ms;

    for (;;) {
      const next = waits.filter(({ tab, at }) => at <= until && !frozen.has(tab)).sort((one, two) => one.at - two.at)[0];

      clock = Math.max(clock, next?.at ?? until);
      for (const sound of tabs.flatMap((tab) => tab.sounds)) if (!sound.paused && sound.flows) sound.move();
      if (next === undefined) return;

      waits = waits.filter((wait) => wait !== next);
      next.go();
      await settled();
    }
  }

  return {
    open,
    pass,
    // The tab looked at, every other one hidden; none looked at hides them all, as another program over the window does.
    look: (at: Tab | null) => {
      for (const tab of tabs) tab.at.rank = tab === at ? 0 : 2;
    },
    // Every open tab hears the briefing and they agree which of them plays it.
    tell: async (id: number, chatId: number) => {
      for (const tab of tabs) if (claims.has(tabs.indexOf(tab))) void tab.desk.hear(heardOf(id, chatId, clock - 1_000));

      await pass(CLAIM_MS);
    },
    // The browser stores nothing from here on.
    keepNothing: () => (keeps = false),
    // How many entries the log of what the browser has played holds.
    logged: () => Object.keys(keptHeard(log, clock)).length,
    // What is heard this moment, over every tab.
    aloud: () => tabs.flatMap((tab) => tab.sounds.filter((sound) => !sound.paused && !sound.muted).map((sound) => sound.id)),
    end: async () => {
      tabs.flatMap((tab) => tab.sounds).find((sound) => !sound.paused && !sound.muted)?.end();
      await settled();
      await pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    },
    starts: (id: number) => tabs.flatMap((tab) => tab.sounds).filter((sound) => sound.id === String(id)).reduce((sum, sound) => sum + sound.started, 0)
  };
}

// A live talk begins or ends in the tab, as the console tells its desk.
function talk(tab: Tab, on: boolean): void {
  tab.at.talking = on;
  if (on) tab.desk.talkBegins();
  tab.desk.followMute();
}

function heardOf(id: number, chatId: number, at = NOW - 1_000): HeardBriefing {
  return { id, chatId, messageId: null, at, title: null, speech: false };
}

// Two tabs, the first playing briefing 1 of room 1 and the second holding briefing 2 of room 2.
async function twoTabs(locked = true, coming: Coming = { flows: true, ready: true }) {
  const browser = standInBrowser(locked);
  const first = browser.open();

  first.at.coming = coming;

  const second = browser.open();

  await browser.tell(1, 1);
  browser.look(second);
  await browser.tell(2, 2);

  return { browser, first, second };
}

describe("briefings in two tabs of one browser", () => {
  test("are heard one after the other, each once", async () => {
    const { browser, second } = await twoTabs();

    expect(browser.aloud()).toEqual(["1"]);
    expect(second.shown()?.phase).toBe("waiting");

    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
    expect(second.shown()?.phase).toBe("playing");

    await browser.end();
    expect(browser.aloud()).toEqual([]);
    expect([browser.starts(1), browser.starts(2)]).toEqual([1, 1]);
  });

  test("of one room stand in the tab that has that room, in order, though another tab is looked at", async () => {
    const { browser, first } = await twoTabs();

    await browser.tell(3, 1);

    expect(first.desk.queued()).toEqual(["briefing:3"]);
  });

  test("move on as the one heard is paused, which waits its turn again when pressed", async () => {
    const { browser, first } = await twoTabs();

    first.shown()?.pause();
    await settled();
    expect(first.shown()?.phase).toBe("paused");
    expect(browser.aloud()).toEqual(["2"]);

    first.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("move on past one the browser refuses to start", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    first.at.refuses = true;
    await browser.tell(1, 1);
    expect(first.shown()?.phase).toBe("blocked");

    browser.look(second);
    await browser.tell(2, 2);
    expect(browser.aloud()).toEqual(["2"]);

    first.at.refuses = false;
    first.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("waiting is dropped with a stop, and the turn passes to the one behind it", async () => {
    const { browser, second } = await twoTabs();
    const third = browser.open();

    browser.look(third);
    await browser.tell(3, 3);
    second.shown()?.stop();
    await browser.end();

    expect(browser.aloud()).toEqual(["3"]);
    expect(browser.starts(2)).toBe(0);
  });

  test("overlap where the browser has no locks, each tab playing its own", async () => {
    const { browser } = await twoTabs(false);

    expect(browser.aloud()).toEqual(["1", "2"]);
  });

  test("come to the tab looked at where the browser has no locks, though another tab has the room", async () => {
    const { browser, first, second } = await twoTabs(false);

    await browser.tell(3, 1);

    expect(first.desk.queued()).toEqual([]);
    expect(second.desk.queued()).toEqual(["briefing:3"]);
  });
});

// A tab playing briefing 1 of room 1 with briefing 2 of it waiting, and another tab with nothing.
async function oneRoom() {
  const browser = standInBrowser();
  const first = browser.open();

  await browser.tell(1, 1);
  await browser.tell(2, 1);

  return { browser, first };
}

describe("a tab's claim", () => {
  test("tells how the tab ranks by itself, which one of an older page tells as its only rank", () => {
    const claim = { kind: "claim" as const, key: "briefing:1", tab: "tab-0", rank: 8 };

    expect(claimWordOf({ ...claim, tabRank: 2 })).toEqual({ ...claim, tabRank: 2 });
    expect(claimWordOf(claim)).toEqual({ ...claim, tabRank: 8 });
  });
});

describe("a tab whose briefing has stopped", () => {
  test("leaves its room to another tab, what waited and what comes, in order and each once", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["2"]);
    expect(first.desk.queued()).toEqual([]);

    await browser.tell(3, 1);
    expect(second.desk.queued()).toEqual(["briefing:3"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["3"]);

    await browser.end();
    expect([1, 2, 3].map(browser.starts)).toEqual([1, 1, 1]);
  });

  test("does so where the browser refuses to start it too", async () => {
    const { browser, first } = await oneRoom();

    browser.open();
    await browser.tell(3, 1);
    first.at.refuses = true;
    await browser.end();
    expect(first.shown()?.phase).toBe("blocked");

    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["3"]);
    await browser.tell(4, 1);
    await browser.end();
    expect(browser.aloud()).toEqual(["4"]);
  });

  test("keeps what waited in its place where no other tab takes it", async () => {
    const { browser, first } = await oneRoom();

    await browser.tell(3, 1);
    first.shown()?.pause();
    await settled();
    await browser.tell(4, 1);
    expect(first.desk.queued()).toEqual(["briefing:2", "briefing:3", "briefing:4"]);

    first.shown()?.play();
    await settled();
    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("does not take its room back as it plays on", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    first.shown()?.play();
    await settled();
    await browser.tell(3, 1);

    expect(browser.aloud()).toEqual(["2"]);
    expect(second.desk.queued()).toEqual(["briefing:3"]);
  });

  test("plays nothing of what it offered once listening is stopped there", async () => {
    const { browser, first } = await oneRoom();

    first.shown()?.pause();
    await settled();
    first.shown()?.stop();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);

    expect(first.shown()).toBeNull();
    expect(browser.starts(2)).toBe(0);
  });

  test("keeps what has waited longer than a briefing is shown, and hands on what is newer", async () => {
    const { browser, first } = await oneRoom();

    await browser.pass(BRIEFING_SHOWN_MS);
    await browser.tell(3, 1);
    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);

    const second = browser.open();

    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["3"]);
    expect(second.queued()).toEqual([]);
    expect(first.queued()).toEqual(["briefing:2"]);
  });

  test("keeps the old before the new where no other tab takes what it hands on", async () => {
    const { browser, first } = await oneRoom();

    await browser.pass(BRIEFING_SHOWN_MS);
    await browser.tell(3, 1);
    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);

    expect(first.queued()).toEqual(["briefing:2", "briefing:3"]);
  });

  test("writes nothing more into the log for the old ones it keeps, however often another tab is shown", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    await browser.pass(BRIEFING_SHOWN_MS);
    first.shown()?.pause();
    await settled();

    const logged = browser.logged();

    for (let shows = 0; shows < 3; shows += 1) {
      second.show();
      await browser.pass(CLAIM_MS);
    }

    expect(browser.logged()).toBe(logged);
    expect(first.queued()).toEqual(["briefing:2"]);
  });

  test("hands on a spoken line before the summary after it, however late the talk is answered for", async () => {
    const browser = standInBrowser();
    const first = browser.open();

    await browser.tell(1, 1);
    void first.desk.hear({ ...heardOf(2, 1), speech: true });
    void first.desk.hear(heardOf(3, 1));
    await browser.pass(CLAIM_MS);

    const second = browser.open();

    second.at.answersIn = 1_000;
    first.shown()?.pause();
    await settled();
    await browser.pass(1_000);

    expect(browser.aloud()).toEqual(["2"]);
    expect(second.queued()).toEqual(["briefing:3"]);
  });

  test("keeps what comes from a hidden tab that never sounded, which has it in order once it is looked at", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    browser.look(first);
    first.shown()?.pause();
    await settled();
    await browser.tell(3, 1);
    expect(browser.aloud()).toEqual([]);
    expect(first.queued()).toEqual(["briefing:2", "briefing:3"]);

    browser.look(second);
    second.show();
    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["2"]);
    expect(second.queued()).toEqual(["briefing:3"]);

    // Hidden again, it has sounded and takes what the stopped tab leaves.
    await browser.end();
    await browser.end();
    browser.look(first);
    await browser.tell(4, 1);
    expect(browser.aloud()).toEqual(["4"]);
  });

  test("hands on one that was still being claimed for it as it stopped", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    await browser.tell(1, 1);
    for (const { desk } of [first, second]) void desk.hear(heardOf(2, 1));
    await browser.pass(CLAIM_MS - 1);
    first.shown()?.pause();
    await settled();
    await browser.pass(1 + CLAIM_MS);

    expect(browser.aloud()).toEqual(["2"]);
    expect(first.desk.queued()).toEqual([]);
  });

  test("keeps the order of what it offered and what was still being claimed, where both come back", async () => {
    const { browser, first } = await oneRoom();

    void first.desk.hear(heardOf(3, 1));
    await browser.pass(CLAIM_MS - 100);
    first.shown()?.pause();
    await settled();
    await browser.pass(2 * CLAIM_MS);

    expect(first.desk.queued()).toEqual(["briefing:2", "briefing:3"]);
  });

  test("starts nothing ahead of what it offered where its own briefing goes meanwhile", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    await browser.tell(1, 1);
    await browser.tell(2, 2);
    void tab.desk.hear(heardOf(3, 2));
    await browser.pass(CLAIM_MS - 100);
    tab.shown()?.pause();
    await settled();
    tab.desk.silence({ chatId: 1, at: NOW });
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);

    expect(browser.aloud()).toEqual(["2"]);
    expect(tab.desk.queued()).toEqual(["briefing:3"]);
  });

  test("has an offer played once though a tab hears of it after another took it", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();
    const late = browser.open();

    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(second.sounds).toHaveLength(1);

    void late.desk.hear(heardOf(2, 1), "tab-0:1");
    await browser.pass(CLAIM_MS);
    expect(late.sounds).toEqual([]);
  });

  test("keeps what waits while the page plays a sound of its own, and offers it after that", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    first.at.page = true;
    first.shown()?.pause();
    await settled();
    await browser.tell(3, 1);
    expect(browser.aloud()).toEqual([]);
    expect(first.desk.queued()).toEqual(["briefing:2", "briefing:3"]);

    first.at.page = false;
    first.desk.resume();
    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["2"]);
    expect(second.desk.queued()).toEqual(["briefing:3"]);
  });

  test("offers what came back to it to a tab that opens, before anything newer", async () => {
    const { browser, first } = await oneRoom();

    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);

    const second = browser.open();

    await browser.tell(3, 1);
    expect(browser.aloud()).toEqual(["2"]);
    expect(second.desk.queued()).toEqual(["briefing:3"]);
  });

  test.each([
    ["is stopped for good", (tab: Tab) => tab.shown()?.stop()],
    ["plays on", (tab: Tab) => tab.shown()?.play()]
  ])("offers it again as the briefing of another stopped tab %s", async (_how, moves) => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    second.at.rank = 1;
    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["2"]);

    await browser.tell(3, 1);
    second.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(first.desk.queued()).toEqual(["briefing:3"]);

    moves(second);
    await settled();
    await browser.pass(CLAIM_MS);
    expect(first.desk.queued()).toEqual([]);

    if (browser.aloud()[0] === "2") await browser.end();
    expect(browser.aloud()).toEqual(["3"]);
    expect(browser.starts(3)).toBe(1);
  });
});

describe("a tab in a live talk", () => {
  test.each([
    ["opens", async (browser: Browser) => void browser.open(true)],
    ["has its own stopped briefing stopped for good", async (browser: Browser) => {
      const tab = browser.open(true);

      browser.look(tab);
      await browser.tell(3, 3);
      tab.shown()?.pause();
      await settled();
      tab.shown()?.stop();
    }]
  ])("says nothing of being free where it %s, so what another tab has waiting stays there", async (_how, moves) => {
    const { browser, first } = await oneRoom();

    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2"]);

    await moves(browser);
    await browser.pass(CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2"]);
  });

  test.each([
    ["is looked at", true],
    ["is hidden", false]
  ])("leaves what waits behind another tab's paused briefing to that tab where it %s", async (_how, looked) => {
    const { browser, first } = await oneRoom();
    const talks = browser.open(true);

    browser.look(looked ? talks : first);
    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2"]);
    expect(talks.sounds).toEqual([]);

    first.shown()?.play();
    await settled();
    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("leaves what a frozen tab offers to that tab, which plays it once it thaws", async () => {
    const { browser, first } = await oneRoom();
    const talks = browser.open(true);

    browser.look(talks);
    first.freeze();
    await browser.pass(60_000);
    expect(talks.sounds).toEqual([]);

    first.thaw();
    await browser.pass(2 * CLAIM_MS);
    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("keeps what only it can take from a closed tab paused through the talk, behind what comes new, until it is pressed", async () => {
    const { browser, first } = await oneRoom();
    const talks = browser.open(true);

    first.leave();
    await browser.pass(CLAIM_MS);
    expect(talks.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });

    await browser.tell(3, 3);
    expect(talks.sounds.at(-1)).toMatchObject({ id: "3", muted: true, paused: false });
    talks.sounds.at(-1)?.end();
    await settled();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);

    talk(talks, false);
    expect(browser.starts(2)).toBe(0);
    expect(talks.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });

    talks.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("silences none of what waited there for another tab's turn as the talk began", async () => {
    const { browser, second } = await twoTabs();

    await browser.tell(3, 2);
    talk(second, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    expect(second.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(second.queued()).toEqual(["briefing:3"]);
    expect([browser.starts(2), browser.starts(3)]).toEqual([0, 0]);

    talk(second, false);
    second.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(second.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });
  });

  test.each([
    ["waited there with it", async (browser: Browser) => {
      await browser.tell(3, 2);
      await browser.pass(BRIEFING_PAUSE_MS);
      await browser.end();
    }],
    ["came there as it played", async (browser: Browser) => {
      await browser.pass(BRIEFING_PAUSE_MS);
      await browser.end();
      await browser.tell(3, 2);
    }]
  ])("keeps what %s behind a briefing another tab's turn delayed, which plays as the talk begins", async (_how, comes) => {
    const { browser, second } = await twoTabs();

    await comes(browser);
    expect(browser.aloud()).toEqual(["2"]);
    expect(second.queued()).toEqual(["briefing:3"]);

    talk(second, true);
    expect(second.sounds.at(-1)).toMatchObject({ id: "2", muted: true, paused: false });
    second.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(second.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });

    talk(second, false);
    await browser.pass(60_000);
    expect(second.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });
    expect(browser.starts(3)).toBe(0);

    second.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["3"]);
    await browser.end();
    expect(browser.starts(3)).toBe(1);
    expect(second.shown()).toBeNull();
  });

  test("keeps what came behind a briefing that waits for its turn again after a freeze", async () => {
    const { browser, first } = await twoTabs();

    first.freeze();
    await settled();
    first.thaw();
    browser.look(first);
    await browser.tell(3, 1);
    expect(browser.aloud()).toEqual(["2"]);
    expect(first.queued()).toEqual(["briefing:3"]);

    talk(first, true);
    first.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(first.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });
    expect(browser.starts(3)).toBe(0);
  });

  test("keeps what came behind the trial voice only where another tab's turn delayed it", async () => {
    const { browser, second } = await twoTabs();

    second.shown()?.stop();
    second.desk.trial("trial", "/settings");
    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    await browser.tell(3, 3);
    expect(browser.aloud()).toEqual(["trial"]);

    talk(second, true);
    await browser.end();
    expect(second.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });

    talk(second, false);
    second.shown()?.stop();
    second.desk.trial("trial", "/settings");
    await settled();
    await browser.tell(4, 4);
    expect(browser.aloud()).toEqual(["trial"]);

    talk(second, true);
    await browser.end();
    expect(second.sounds.at(-1)).toMatchObject({ id: "4", muted: true, paused: false });
  });

  test.each([
    ["", 0],
    [", also where it is looked at itself before the tabs agree", CLAIM_MS / 2]
  ])("keeps what its room brought there from the tab looked at, which would have played it at once%s", async (_how, looked) => {
    const browser = standInBrowser();
    const hidden = browser.open();

    await browser.tell(1, 1);

    const second = browser.open();

    browser.look(second);
    for (const tab of [hidden, second]) void tab.desk.hear(heardOf(2, 1));
    await browser.pass(looked);
    if (looked > 0) browser.look(hidden);
    await browser.pass(CLAIM_MS);
    expect(hidden.queued()).toEqual(["briefing:2"]);

    talk(hidden, true);
    hidden.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(hidden.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(browser.starts(2)).toBe(0);
  });

  test.each([
    ["one that had sounded, which comes first by its name", async (browser: Browser, other: Tab) => {
      browser.look(other);
      await browser.tell(9, 9);
      await browser.end();
    }, false],
    ["one that never sounded, which comes first by its name", async () => undefined, false],
    ["one that is looked at and stands paused", async (browser: Browser, other: Tab) => {
      browser.look(other);
      await browser.tell(9, 9);
      other.shown()?.pause();
      await settled();
    }, true]
  ])("keeps what came to it, hidden, rather than to %s", async (_how, before, looked) => {
    const browser = standInBrowser();
    const other = browser.open();

    await before(browser, other);

    const hidden = browser.open();

    browser.look(hidden);
    await browser.tell(1, 1);
    browser.look(looked ? other : null);
    await browser.tell(2, 1);
    expect(browser.aloud()).toEqual(["1"]);
    expect(hidden.queued()).toEqual(["briefing:2"]);

    talk(hidden, true);
    hidden.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(hidden.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(browser.starts(2)).toBe(0);
  });

  // Two hidden tabs with nothing to play, the older of which never sounded and so leaves what comes to the newer.
  async function twoHidden() {
    const browser = standInBrowser();
    const older = browser.open();
    const newer = browser.open();

    browser.look(newer);
    await browser.tell(1, 1);
    await browser.end();
    browser.look(null);

    return { browser, older, newer };
  }

  test("keeps what it has only just taken from another tab that claimed it before this one heard of it", async () => {
    const { browser, older, newer } = await twoHidden();

    newer.at.coming = { flows: false, ready: false };
    void older.desk.hear(heardOf(2, 2));
    await browser.pass(100);
    void newer.desk.hear(heardOf(2, 2));
    await browser.pass(CLAIM_MS);
    expect(newer.shown()).toMatchObject({ key: "briefing:2", phase: "loading" });

    talk(newer, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(newer.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(newer.sounds.at(-1)).toMatchObject({ id: "2", muted: false, paused: true });
  });

  test("keeps what it was claiming as it froze, which another tab had left to it", async () => {
    const { browser, older, newer } = await twoHidden();

    void older.desk.hear(heardOf(2, 2));
    await browser.pass(100);
    void newer.desk.hear(heardOf(2, 2));
    await browser.pass(CLAIM_MS - 50);
    newer.freeze();
    await browser.pass(60_000);
    expect(older.sounds).toEqual([]);

    newer.thaw();
    await browser.pass(100);
    talk(newer, true);
    await browser.pass(CLAIM_MS);
    expect(newer.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(browser.starts(2)).toBe(0);
  });

  test("keeps what it was offering the other tabs as it froze, and that came back to it", async () => {
    const { browser, first } = await oneRoom();

    first.shown()?.pause();
    await settled();
    expect(first.queued()).toEqual([]);
    first.freeze();
    await browser.pass(60_000);
    first.thaw();
    await browser.pass(2 * CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2"]);

    first.shown()?.play();
    await settled();
    talk(first, true);
    first.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(first.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(browser.starts(2)).toBe(0);
  });

  test("plays what it would have played by its name alone on without a sound where every tab is hidden", async () => {
    const browser = standInBrowser();
    const older = browser.open();

    await browser.tell(1, 1);
    browser.open();
    browser.look(null);
    await browser.tell(2, 1);
    talk(older, true);
    older.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(older.sounds.at(-1)).toMatchObject({ id: "2", muted: true, paused: false });
  });

  test("plays its own that came back from an offer on without a sound, though a tab in a live talk was offered it", async () => {
    const { browser, first } = await oneRoom();
    const other = browser.open(true);

    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2"]);

    talk(other, false);
    first.shown()?.play();
    await settled();
    talk(first, true);
    first.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(first.sounds.at(-1)).toMatchObject({ id: "2", muted: true, paused: false });
  });

  test.each([
    ["alone in its browser", false],
    ["beside a hidden one with nothing to play", true]
  ])("plays what no other tab delayed on without a sound %s", async (_how, beside) => {
    const browser = standInBrowser();
    const tab = browser.open();

    if (beside) browser.open();
    browser.look(tab);
    await browser.tell(1, 1);
    await browser.tell(2, 1);
    talk(tab, true);
    tab.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(tab.sounds.at(-1)).toMatchObject({ id: "2", muted: true, paused: false });
  });

  test("keeps what it is offering the other tabs as the talk begins, behind one handed to it that was paused", async () => {
    const { browser, first } = await oneRoom();
    const talks = browser.open();

    talks.at.coming = { flows: false, ready: false };
    browser.look(talks);
    first.leave();
    await browser.pass(CLAIM_MS);
    await browser.tell(3, 1);
    expect(talks.queued()).toEqual(["briefing:3"]);

    talks.shown()?.pause();
    await settled();
    expect(talks.queued()).toEqual([]);

    talk(talks, true);
    await browser.pass(60_000);
    talk(talks, false);
    expect(browser.starts(3)).toBe(0);
    expect([talks.shown()?.key, ...talks.queued()].sort()).toEqual(["briefing:2", "briefing:3"]);
    expect(talks.shown()?.phase).toBe("paused");
  });

  test("keeps what it is offering the other tabs as the talk begins, behind one that waits its turn again", async () => {
    const browser = standInBrowser();
    const tab = browser.open();
    const other = browser.open();

    await browser.tell(1, 1);
    browser.look(other);
    await browser.tell(2, 2);
    browser.look(tab);
    await browser.tell(3, 1);
    other.at.rank = 40;
    tab.shown()?.pause();
    await settled();
    tab.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);
    expect(tab.queued()).toEqual([]);

    talk(tab, true);
    await browser.pass(CLAIM_MS);
    tab.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(tab.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });
    expect(browser.starts(3)).toBe(0);
  });

  test("plays what comes new during the talk on without a sound, though it stands behind a delayed one", async () => {
    const { browser, second } = await twoTabs();

    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    talk(second, true);
    await browser.tell(3, 2);
    second.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(second.sounds.at(-1)).toMatchObject({ id: "3", muted: true, paused: false });
  });

  test("plays what comes behind a new one that an old talk's paused one made way for on without a sound", async () => {
    const { browser, second } = await twoTabs();

    talk(second, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    talk(second, false);
    await browser.tell(3, 3);
    await browser.tell(4, 3);
    expect(browser.aloud()).toEqual(["3"]);

    talk(second, true);
    second.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(second.sounds.at(-1)).toMatchObject({ id: "4", muted: true, paused: false });
  });

  test("keeps what waited behind a briefing that was stopped while another tab's turn delayed it", async () => {
    const { browser, first, second } = await twoTabs();

    await browser.tell(3, 3);
    await browser.tell(4, 3);
    await browser.pass(BRIEFING_PAUSE_MS);
    first.sounds[0]?.end();
    second.desk.silence({ chatId: 2, at: NOW + 60_000 });
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["3"]);

    talk(second, true);
    second.sounds.at(-1)?.end();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(second.shown()).toMatchObject({ key: "briefing:4", phase: "paused" });
  });

  test("plays one it kept paused aloud at the first press, also during the talk", async () => {
    const { browser, second } = await twoTabs();

    talk(second, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    second.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("silences nothing handed to it that the page's own sound held back as the talk began", async () => {
    const { browser, first } = await oneRoom();
    const talks = browser.open();

    talks.at.page = true;
    first.leave();
    await browser.pass(CLAIM_MS);
    talk(talks, true);
    await browser.pass(BRIEFING_PAUSE_MS);

    expect(talks.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(browser.starts(2)).toBe(0);
  });

  test("plays one that came new and was held back by the page's own sound on without a sound, as any that comes new", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    tab.at.page = true;
    await browser.tell(1, 1);
    expect(browser.starts(1)).toBe(0);

    talk(tab, true);
    await settled();
    expect(tab.sounds).toHaveLength(1);
    expect(tab.sounds[0]).toMatchObject({ muted: true, paused: false, started: 1 });
  });

  test("plays one that had begun on where it is without a sound, though it waits for its turn again", async () => {
    const { browser, first } = await twoTabs();

    first.freeze();
    first.thaw();
    await settled();
    expect(first.shown()?.phase).toBe("waiting");

    talk(first, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(first.sounds).toHaveLength(1);
    expect(first.sounds[0]).toMatchObject({ id: "1", muted: true, paused: false });
  });

  test("leaves the trial voice waiting its turn, with the press that asked for it", async () => {
    const browser = standInBrowser();

    browser.open();

    const talks = browser.open();

    await browser.tell(1, 1);
    talks.at.needsPress = true;
    talks.at.pressing = true;
    talks.desk.trial("trial", "/settings");
    talks.at.pressing = false;
    await settled();
    expect(talks.shown()).toMatchObject({ key: BRIEFING_TRIAL_KEY, phase: "waiting" });

    talk(talks, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    expect(browser.aloud()).toEqual(["trial"]);
  });

  test("silences another talk's line waiting its turn there at once, and keeps the briefing behind it paused", async () => {
    const browser = standInBrowser();

    browser.open();

    const talks = browser.open();

    await browser.tell(1, 1);
    sayLine(talks, 7);
    await browser.pass(CLAIM_MS);
    void talks.desk.hear(heardOf(8, 8));
    await browser.pass(CLAIM_MS);
    expect(talks.queued()).toEqual(["briefing:8"]);

    talk(talks, true);
    await settled();
    expect(talks.sounds[0]).toMatchObject({ id: "7", muted: true, paused: false, started: 1 });

    talks.sounds[0]?.end();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(talks.shown()).toMatchObject({ key: "briefing:8", phase: "paused" });
  });

  test("silences nothing handed to it that waited behind the briefing it was playing as the talk began", async () => {
    const { browser, first, second } = await twoTabs();

    await browser.tell(3, 1);
    first.leave();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["2"]);

    talk(second, true);
    second.sounds.at(-1)?.end();
    await settled();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);

    expect(second.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });
    expect(browser.starts(3)).toBe(0);
  });

  test("keeps what came new behind one handed to it too, in their order", async () => {
    const { browser, first, second } = await twoTabs();

    await browser.tell(3, 1);
    first.leave();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    await browser.tell(4, 4);
    expect(second.queued()).toEqual(["briefing:3", "briefing:4"]);

    talk(second, true);
    second.sounds.at(-1)?.end();
    await settled();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);

    expect(second.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });
    expect(second.queued()).toEqual(["briefing:4"]);
    expect([browser.starts(3), browser.starts(4)]).toEqual([0, 0]);
  });

  test("leaves one handed to it that the browser refused where it stands, for a press that is heard", async () => {
    const { browser, first } = await oneRoom();
    const talks = browser.open();

    talks.at.refuses = true;
    first.leave();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(talks.shown()?.phase).toBe("blocked");

    talk(talks, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(talks.shown()).toMatchObject({ key: "briefing:2", phase: "blocked" });

    talks.at.refuses = false;
    talks.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("leaves one an earlier talk had kept paused where it stands", async () => {
    const { browser, first } = await oneRoom();
    const talks = browser.open(true);

    first.leave();
    await browser.pass(CLAIM_MS);
    talk(talks, false);
    talk(talks, true);
    await settled();

    expect(talks.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(talks.sounds).toHaveLength(1);
  });

  test("plays one it had kept paused where another tab hands it back after the talk", async () => {
    const { browser, first } = await oneRoom();
    const talks = browser.open(true);

    first.leave();
    await browser.pass(CLAIM_MS);

    const third = browser.open();

    third.at.needsPress = true;
    talks.freeze();
    await browser.pass(CLAIM_MS);
    expect(third.shown()?.key).toBe("briefing:2");

    talks.thaw();
    talk(talks, false);
    third.leave();
    await browser.pass(2 * CLAIM_MS);
    expect(browser.aloud()).toEqual(["2"]);
  });
});

describe("a briefing the engine stopped", () => {
  test("does not play where the stop comes once its tab won it back and before all it offered is settled", async () => {
    const { browser, first } = await oneRoom();

    first.at.answersIn = 1_000;
    void first.desk.hear({ ...heardOf(3, 2), speech: true });
    await browser.pass(CLAIM_MS + 1_000);
    expect(first.queued()).toEqual(["briefing:2", "briefing:3"]);

    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS + 100);
    first.desk.silence({ chatId: 1, at: NOW });
    await browser.pass(1_000 + BRIEFING_PAUSE_MS);

    expect(browser.aloud()).toEqual(["3"]);
    expect(first.queued()).toEqual([]);
  });

  test("does not play where its tab was frozen past the time a briefing is shown and hears of the stop as it claims it", async () => {
    const { browser, first } = await oneRoom();

    first.freeze();
    await browser.pass(BRIEFING_SHOWN_MS + 60_000);
    first.thaw();
    first.desk.silence({ chatId: 1, at: NOW + 1_000 });
    await browser.pass(2 * CLAIM_MS + BRIEFING_PAUSE_MS);

    expect(browser.starts(2)).toBe(0);
    expect(first.shown()).toBeNull();
  });
});

describe("the turn of a briefing that is over", () => {
  test.each([
    ["ends", (tab: Tab) => tab.sounds[0]?.end()],
    ["is stopped", (tab: Tab) => tab.shown()?.stop()]
  ])("passes to another tab a breath after it %s", async (_how, over) => {
    const { browser, first } = await twoTabs();

    over(first);
    await browser.pass(BRIEFING_PAUSE_MS - 1);
    expect(browser.aloud()).toEqual([]);

    await browser.pass(1);
    expect(browser.aloud()).toEqual(["2"]);
  });
});

describe("a sound that makes no progress", () => {
  test("gives its turn up where it never came, and waits its turn again once it comes", async () => {
    const { browser, first } = await twoTabs(true, { flows: false, ready: false });

    await browser.pass(STILL_MS - CLAIM_MS - 1);
    expect(browser.aloud()).toEqual(["1"]);

    await browser.pass(1);
    expect(browser.aloud()).toEqual(["2"]);
    expect(first.shown()?.phase).toBe("paused");

    first.sounds[0]?.arrive();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
    expect(first.shown()?.phase).toBe("playing");
  });

  test("gives its turn up where it stops midway, and one started again from outside waits too", async () => {
    const { browser, first } = await twoTabs();
    const [sound] = first.sounds;

    sound?.stall();
    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual(["2"]);

    if (sound !== undefined) sound.flows = true;
    void sound?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("keeps its turn while it still moves now and then", async () => {
    const { browser, first } = await twoTabs();

    first.sounds[0]?.stall();

    for (let moves = 0; moves < 3; moves += 1) {
      await browser.pass(STILL_MS - 1_000);
      first.sounds[0]?.move();
      expect(browser.aloud()).toEqual(["1"]);
    }
  });

  test("gives its turn up for good where its data only trickles in and none of it plays", async () => {
    const { browser, first } = await twoTabs(true, { flows: false, ready: true });
    const trickle = async (ms: number): Promise<void> => {
      for (let left = ms; left > 0; left -= 1_000) {
        first.sounds[0]?.trickle();
        await browser.pass(Math.min(left, 1_000));
      }
    };

    await trickle(UNPLAYED_MS - CLAIM_MS - 1);
    expect(browser.aloud()).toEqual(["1"]);

    await trickle(1);
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    await trickle(UNPLAYED_MS);
    expect(browser.aloud()).toEqual([]);
  });

  test("asks again at once where the browser calls it ready, and no more after a turn it never moved in", async () => {
    const { browser, first } = await twoTabs(true, { flows: false, ready: true });

    first.sounds[0]?.move();
    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);

    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual([]);

    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual([]);
  });

  test("asks again as its tab is shown, where a hidden one's sound stood still though ready", async () => {
    const { browser, first } = await twoTabs(true, { flows: false, ready: true });

    await browser.pass(STILL_MS);
    await browser.end();
    expect(browser.aloud()).toEqual([]);

    first.show();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("asks again once where its tab was shown before it gave the turn up, and once more each time it is shown", async () => {
    const { browser, first } = await twoTabs(true, { flows: false, ready: true });

    browser.look(first);
    first.show();
    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);

    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual([]);

    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual([]);

    first.show();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);

    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual([]);
  });

  test("stays paused as its tab is shown where its reader paused it or its data has not come", async () => {
    const paused = await twoTabs();
    const missing = await twoTabs(true, { flows: false, ready: false });

    paused.first.shown()?.pause();
    await settled();
    await missing.browser.pass(STILL_MS);

    for (const { browser, first } of [paused, missing]) {
      await browser.end();
      first.show();
      await settled();
      expect(browser.aloud()).toEqual([]);
    }
  });

  test("stays behind the page's own sound when it comes", async () => {
    const { browser, first } = await twoTabs(true, { flows: false, ready: false });

    await browser.pass(STILL_MS);
    first.at.page = true;
    first.sounds[0]?.arrive();
    await browser.end();
    expect(browser.aloud()).toEqual([]);

    first.at.page = false;
    first.desk.resume();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("goes on without a turn when it comes to a device muted meanwhile", async () => {
    const { browser, first } = await twoTabs(true, { flows: false, ready: false });

    await browser.pass(STILL_MS);
    first.at.muted = true;
    first.desk.followMute();
    expect(first.shown()?.phase).toBe("paused");

    first.sounds[0]?.arrive();
    await settled();

    expect(first.sounds[0]?.paused).toBe(false);
    expect(first.shown()?.phase).toBe("playing");
    expect(browser.aloud()).toEqual(["2"]);
  });
});

describe("a sound that has played all its data before its response closes", () => {
  test.each([
    ["ready again", true],
    ["nothing", false]
  ])("ends without starting over where the browser tells %s, and what waits behind it plays", async (_how, told) => {
    const { browser, first } = await oneRoom();
    const [sound] = first.sounds;

    sound?.stall();
    await browser.pass(STILL_MS + 2_000);
    expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });

    sound?.complete(told);
    await browser.pass(END_READ_MS + BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["2"]);
    expect(browser.starts(1)).toBe(1);

    await browser.end();
    expect(first.shown()).toBeNull();
  });

  test("ends without starting over where it waited for a turn again meanwhile", async () => {
    const { browser, first } = await twoTabs();
    const [sound] = first.sounds;

    sound?.stall();
    first.freeze();
    first.thaw();
    await settled();
    expect(first.shown()?.phase).toBe("waiting");

    sound?.complete(false);
    await browser.end();
    await browser.pass(BRIEFING_SETTLE_MS);
    expect(first.shown()).toBeNull();
    expect(browser.starts(1)).toBe(1);
  });

  test.each([
    ["the page plays a sound of its own as the turn comes", async (browser: Browser, tab: Tab, closes: () => void) => {
      tab.at.page = true;
      await browser.end();
      closes();
      tab.at.page = false;
      tab.desk.resume();
    }],
    ["its reader presses play before the response closes", async (browser: Browser, tab: Tab, closes: () => void) => {
      tab.shown()?.play();
      await settled();
      closes();
      await browser.end();
    }],
    ["its reader presses play after the response closed", async (browser: Browser, tab: Tab, closes: () => void) => {
      closes();
      tab.shown()?.play();
      await browser.end();
    }],
    ["the device is muted", async (_browser: Browser, tab: Tab, closes: () => void) => {
      closes();
      tab.at.muted = true;
      tab.desk.followMute();
    }],
    ["a live talk begins in its tab", async (_browser: Browser, tab: Tab, closes: () => void) => {
      closes();
      tab.at.talking = true;
      tab.desk.followMute();
    }]
  ])("ends without starting over where it waits behind another tab and %s", async (_what, happens) => {
    const { browser, first } = await twoTabs();
    const [sound] = first.sounds;

    sound?.stall();
    first.freeze();
    first.thaw();
    await settled();
    expect(first.shown()?.phase).toBe("waiting");

    await happens(browser, first, () => sound?.complete(false));
    await settled();
    await browser.pass(BRIEFING_SETTLE_MS);
    expect(browser.starts(1)).toBe(1);
    expect(first.shown()).toBeNull();
  });

  test("plays again where its reader presses play once it has ended", async () => {
    const { browser, first } = await twoTabs();

    first.sounds[0]?.end();
    first.shown()?.play();
    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();

    expect(browser.aloud()).toEqual(["1"]);
    expect(browser.starts(1)).toBe(2);
  });
});

describe("a briefing with nothing before it", () => {
  test("reads as loading, not as waiting its turn, until its sound comes", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    tab.at.coming = { flows: false, ready: false };
    await browser.tell(1, 1);
    await browser.pass(4_000);
    expect(tab.shown()?.phase).toBe("loading");

    tab.sounds[0]?.arrive();
    await settled();
    expect(tab.shown()?.phase).toBe("playing");
  });
});

describe("a tab that freezes", () => {
  test("comes after a hidden one that never sounded", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    browser.look(first);
    first.freeze();
    await browser.pass(CLAIM_MS);

    expect(second.desk.playing()).toBe("briefing:2");
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("lets another tab play, and plays on in its turn once it thaws", async () => {
    const { browser, first } = await twoTabs();

    first.freeze();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    first.thaw();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
    expect(first.shown()?.phase).toBe("playing");
  });

  test("has what it waited to play heard in another tab, once", async () => {
    const { browser, first, second } = await twoTabs();

    second.freeze();
    await browser.pass(CLAIM_MS);
    expect(first.desk.queued()).toEqual(["briefing:2"]);

    second.thaw();
    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
    expect(first.sounds).toHaveLength(2);

    await browser.end();
    expect(browser.aloud()).toEqual([]);
    expect(browser.starts(2)).toBe(1);
  });

  test("gives back at once the turn it kept for the breath", async () => {
    const { browser, first } = await twoTabs();

    first.sounds[0]?.end();
    await settled();
    first.freeze();
    await settled();

    expect(browser.aloud()).toEqual(["2"]);
  });

  test.each([
    ["first", ([first, second]: Tab[]) => [first, second]],
    ["last", ([first, second]: Tab[]) => [second, first]]
  ])("loses nothing and doubles nothing where every tab freezes and it thaws %s", async (_when, order) => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    await browser.tell(3, 1);
    first.freeze();
    await browser.pass(100);
    second.freeze();
    await browser.pass(60_000);
    expect(browser.aloud()).toEqual([]);

    for (const tab of order([first, second])) {
      tab?.thaw();
      await browser.pass(50);
    }

    await browser.pass(2 * CLAIM_MS + BRIEFING_PAUSE_MS);

    const heard: string[][] = [];

    for (let ends = 0; ends < 4; ends += 1) {
      heard.push(browser.aloud());
      await browser.end();
    }

    expect(heard).toEqual([["1"], ["2"], ["3"], []]);
    expect([2, 3].map(browser.starts)).toEqual([1, 1]);
  });

  test("leaves what is being claimed to the tabs awake", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    for (const { desk } of [first, second]) void desk.hear(heardOf(1, 1));
    await browser.pass(100);
    first.freeze();
    await browser.pass(CLAIM_MS);
    expect(second.sounds.map((sound) => sound.started)).toEqual([1]);

    first.thaw();
    await browser.pass(2 * CLAIM_MS);
    expect(first.sounds).toEqual([]);
  });

  test("claims anew once it thaws what no other tab took", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    void tab.desk.hear(heardOf(1, 1));
    await browser.pass(100);
    tab.freeze();
    await browser.pass(60_000);
    tab.thaw();
    await browser.pass(2 * CLAIM_MS);

    expect(browser.aloud()).toEqual(["1"]);
  });

  test("stands in no other tab's way where that one hears of the briefing later", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    void first.desk.hear(heardOf(1, 1));
    await browser.pass(100);
    first.freeze();
    void second.desk.hear(heardOf(1, 1));
    await browser.pass(CLAIM_MS);

    expect(second.sounds.map((sound) => sound.started)).toEqual([1]);
  });

  test("gives up its place in the line for the turn, and takes one again once it thaws", async () => {
    const { browser, first } = await twoTabs();

    first.shown()?.pause();
    await settled();
    first.shown()?.play();
    await settled();

    const third = browser.open();

    browser.look(third);
    await browser.tell(3, 3);
    first.freeze();
    await browser.end();
    expect(browser.aloud()).toEqual(["3"]);

    first.thaw();
    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test.each([
    ["offered as it froze", "2", async ({ browser, second }: Awaited<ReturnType<typeof twoTabs>>) => {
      second.freeze();
      await browser.pass(CLAIM_MS);
    }],
    ["was still claiming", "3", async ({ browser, first, second }: Awaited<ReturnType<typeof twoTabs>>) => {
      second.shown()?.stop();
      for (const { desk } of [first, second]) void desk.hear(heardOf(3, 3));
      await browser.pass(100);
      second.freeze();
      await browser.pass(CLAIM_MS);
    }]
  ])("plays nothing again of what it %s and another tab played, though it thaws a day later having missed every word", async (_what, id, freezes) => {
    const tabs = await twoTabs();
    const { browser, second } = tabs;

    second.at.deaf = true;
    await freezes(tabs);
    await browser.end();
    expect(browser.aloud()).toEqual([id]);

    await browser.end();
    await browser.pass(24 * 60 * 60_000);
    second.thaw();
    await browser.pass(2 * CLAIM_MS + BRIEFING_PAUSE_MS);

    expect(second.shown()).toBeNull();
    expect(browser.aloud()).toEqual([]);
  });

  test("takes what waits behind a paused one in another tab once it thaws with nothing playing", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    second.at.deaf = true;
    second.freeze();
    first.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2"]);

    second.thaw();
    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["2"]);
    expect(first.queued()).toEqual([]);
  });

  test("leaves one the reader paused where it stands", async () => {
    const { browser, first } = await oneRoom();

    first.shown()?.pause();
    await settled();
    first.freeze();
    first.thaw();
    await settled();

    expect(browser.aloud()).toEqual([]);
    expect(first.shown()?.phase).toBe("paused");
  });
});

describe("a sound that cannot be loaded, unpressed", () => {
  test.each([
    ["waits its turn again after a freeze", async (browser: Browser, first: Tab) => {
      first.freeze();
      first.thaw();
      await settled();
      first.sounds[0]?.fail();
      await settled();
      expect(first.shown()?.phase).toBe("paused");
      await browser.end();
    }],
    ["plays on after a freeze", async (browser: Browser, first: Tab) => {
      first.freeze();
      first.thaw();
      await settled();
      await browser.end();
      expect(browser.aloud()).toEqual(["1"]);
      first.sounds[0]?.fail();
    }],
    ["has given its turn up to a freeze", async (browser: Browser, first: Tab) => {
      first.freeze();
      first.sounds[0]?.fail();
      first.thaw();
      await settled();
      expect(first.shown()?.phase).toBe("paused");
      await browser.end();
    }]
  ])("stays paused without a notice where it %s, and plays once it is pressed", async (_when, fails) => {
    const { browser, first } = await twoTabs();
    const [sound] = first.sounds;

    await fails(browser, first);
    await settled();
    expect(browser.aloud()).toEqual([]);
    expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect(first.failures()).toBe(0);

    if (sound !== undefined) sound.fails = false;
    first.shown()?.play();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("stays paused where it only waited behind another as its tab froze", async () => {
    const { browser, first } = await oneRoom();

    first.freeze();
    first.thaw();
    await browser.pass(2 * CLAIM_MS);
    first.at.coming = { flows: false, ready: false };
    await browser.end();
    first.sounds.at(-1)?.fail();
    await settled();

    expect(first.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(first.failures()).toBe(0);
  });

  test("does not start by itself as the page's own sound stops, though it waited its turn as it failed", async () => {
    const { browser, first } = await twoTabs();
    const [sound] = first.sounds;

    if (sound === undefined) throw new Error("the briefing has no sound");

    first.freeze();
    first.thaw();
    await settled();
    expect(first.shown()?.phase).toBe("waiting");
    sound.fail();
    await settled();
    await browser.end();
    sound.fails = false;
    first.desk.resume();
    await settled();

    expect(browser.aloud()).toEqual([]);
    expect(first.shown()?.phase).toBe("paused");
  });

  test("leaves a new briefing to its tab, the one looked at, where a live talk had left it paused", async () => {
    const { browser, first, second } = await twoTabs();

    talk(second, true);
    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    second.sounds.at(-1)?.fail();
    await settled();
    expect(second.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(second.failures()).toBe(0);

    talk(second, false);
    await browser.tell(3, 3);
    expect(browser.aloud()).toEqual(["3"]);
    expect(second.shown()?.key).toBe("briefing:3");
    expect(first.sounds).toHaveLength(1);
  });

  test("goes with a notice where only another tab's turn delayed it", async () => {
    const { browser, second } = await twoTabs();

    await browser.pass(BRIEFING_PAUSE_MS);
    await browser.end();
    second.sounds.at(-1)?.fail();
    await settled();
    expect(second.failures()).toBe(1);
    expect(second.shown()).toBeNull();
  });

  test("goes with a notice where it is the trial voice, asked for at a press, though a freeze delayed it", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    await browser.tell(1, 1);
    tab.desk.trial("trial", "/settings");
    tab.freeze();
    tab.thaw();
    await settled();
    tab.at.coming = { flows: false, ready: false };
    await browser.end();
    expect(tab.shown()?.key).toBe(BRIEFING_TRIAL_KEY);
    tab.sounds.at(-1)?.fail();
    await settled();

    expect(tab.shown()).toBeNull();
    expect(tab.failures()).toBe(1);
  });

  test("keeps nothing behind it where it is a talk's line, which has no player to press", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    sayLine(tab, 7);
    await browser.pass(CLAIM_MS);
    tab.freeze();
    tab.thaw();
    await settled();
    await browser.tell(1, 1);
    expect(tab.queued()).toEqual(["briefing:1"]);
    tab.sounds[0]?.fail();
    await browser.pass(BRIEFING_PAUSE_MS);

    expect(browser.aloud()).toEqual(["1"]);
  });

  test("goes with a notice once it fails after a press, and the one behind it plays", async () => {
    const { browser, first } = await oneRoom();

    first.freeze();
    first.thaw();
    await browser.pass(2 * CLAIM_MS);
    first.sounds[0]?.fail();
    await browser.pass(CLAIM_MS);
    expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect(first.queued()).toEqual(["briefing:2"]);

    first.shown()?.play();
    await settled();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(first.failures()).toBe(1);
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("leaves the one behind it to another tab", async () => {
    const { browser, first } = await oneRoom();

    first.freeze();
    first.thaw();
    await browser.pass(2 * CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2"]);
    browser.open();
    first.sounds[0]?.fail();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);

    expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("stays paused where another tab handed it over", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    second.at.coming = { flows: false, ready: false };
    first.leave();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    second.sounds[0]?.fail();
    await settled();

    expect(second.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(second.failures()).toBe(0);
  });

  test("stays paused where its tab froze before it began and took it back", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    tab.at.coming = { flows: false, ready: false };
    await browser.tell(1, 1);
    tab.freeze();
    tab.thaw();
    await browser.pass(2 * CLAIM_MS + BRIEFING_PAUSE_MS);
    tab.sounds.at(-1)?.fail();
    await settled();

    expect(tab.sounds).toHaveLength(2);
    expect(tab.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect(tab.failures()).toBe(0);
  });
});

describe("a sound still being made in a tab that thaws", () => {
  test.each([
    ["loads", false],
    ["fails to load", true]
  ])("stands paused where the browser has no locks and it %s again, and plays on once it is pressed, the next one after it", async (_how, fails) => {
    const browser = standInBrowser(false);
    const tab = browser.open();

    await browser.tell(1, 1);
    await browser.tell(2, 1);

    const [sound] = tab.sounds;

    if (sound === undefined) throw new Error("the briefing has no sound");

    sound.grows = true;
    tab.freeze();
    tab.thaw();
    await settled();
    if (fails) sound.fail();
    await settled();
    expect(tab.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect(tab.queued()).toEqual(["briefing:2"]);
    expect(tab.failures()).toBe(0);

    sound.fails = false;
    tab.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("asks for its turn again by itself, though the page tells of the thaw twice", async () => {
    const { browser, first } = await twoTabs();
    const [sound] = first.sounds;

    if (sound === undefined) throw new Error("the briefing has no sound");

    sound.grows = true;
    first.freeze();
    first.thaw();
    await settled();
    expect(first.shown()?.phase).toBe("waiting");

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("gives its turn up where it was paused as the page froze, before the browser told of the pause", async () => {
    const { browser, first } = await twoTabs();
    const [sound] = first.sounds;

    if (sound === undefined) throw new Error("the briefing has no sound");

    sound.grows = true;
    first.shown()?.pause();
    first.freeze();
    first.thaw();
    await settled();

    expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("still plays by itself once the page's own sound it waited behind stops", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    await browser.tell(1, 1);
    tab.at.page = true;
    for (let times = 0; times < 2; times += 1) {
      tab.freeze();
      tab.thaw();
      await settled();
    }
    expect(browser.aloud()).toEqual([]);
    expect(tab.shown()?.phase).toBe("waiting");

    tab.at.page = false;
    tab.desk.resume();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);
  });
});

// A line of a live talk held on another device, heard by one tab alone.
function sayLine(tab: Tab, id: number): void {
  tab.at.talk = true;
  void tab.desk.hear({ ...heardOf(id, 9), speech: true });
}

interface Line {
  browser: Browser;
  tab: Tab;
  sound: TabSound;
  other: Tab;
}

// A line of a live talk given its turn just now, its data coming or not, and another tab with nothing.
async function lineAlone(comes: boolean): Promise<Line> {
  const browser = standInBrowser();
  const tab = browser.open();
  const other = browser.open();

  tab.at.coming = { flows: comes, ready: comes };
  sayLine(tab, 7);
  await browser.pass(CLAIM_MS);

  const [sound] = tab.sounds;

  if (sound === undefined) throw new Error("the line has no sound");

  return { browser, tab, sound, other };
}

describe("a live talk's line", () => {
  test("is dropped once it has waited a while for another tab's voice", async () => {
    const { browser, second } = await twoTabs();

    second.shown()?.stop();
    sayLine(second, 7);
    await browser.pass(CLAIM_MS + TALK_WAIT_MS - 1);
    expect(second.desk.playing()).toBe("briefing:7");

    await browser.pass(1);
    expect(second.desk.playing()).toBeNull();

    await browser.end();
    expect(browser.aloud()).toEqual([]);
  });

  test("plays where its turn comes before that", async () => {
    const { browser, second } = await twoTabs();

    second.shown()?.stop();
    sayLine(second, 7);
    await browser.pass(CLAIM_MS + TALK_WAIT_MS - BRIEFING_PAUSE_MS - 1);
    await browser.end();

    expect(browser.aloud()).toEqual(["7"]);
  });

  test("is dropped alone where it stands behind a briefing that waits", async () => {
    const { browser, second } = await twoTabs();

    sayLine(second, 7);
    await browser.pass(CLAIM_MS);
    expect(second.desk.queued()).toEqual(["briefing:7"]);

    await browser.pass(TALK_WAIT_MS);
    expect(second.desk.queued()).toEqual([]);
    expect(second.desk.playing()).toBe("briefing:2");
  });

  test("waits out its own tab's voice however long, and then another tab's only a while", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    sayLine(second, 7);
    sayLine(second, 8);
    sayLine(second, 9);
    await browser.pass(CLAIM_MS + 5_000);
    second.sounds[0]?.end();
    await settled();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["8"]);

    void first.desk.hear(heardOf(1, 1));
    await browser.pass(CLAIM_MS);
    second.sounds[1]?.end();
    await settled();
    await browser.pass(BRIEFING_PAUSE_MS + TALK_WAIT_MS - 1);
    expect(browser.aloud()).toEqual(["1"]);
    expect(second.desk.playing()).toBe("briefing:9");

    await browser.pass(1);
    expect(second.desk.playing()).toBeNull();
  });

  test("waits as long as any for another tab's voice where it begins to wait a while after it came", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    sayLine(second, 7);
    await browser.pass(CLAIM_MS);
    sayLine(second, 8);
    void first.desk.hear(heardOf(1, 1));
    await browser.pass(CLAIM_MS + 1_000);
    second.sounds[0]?.end();
    await settled();
    await browser.pass(BRIEFING_PAUSE_MS + TALK_WAIT_MS - 1);
    expect(browser.aloud()).toEqual(["1"]);
    expect(second.desk.playing()).toBe("briefing:8");

    await browser.pass(1);
    expect(second.desk.playing()).toBeNull();
  });

  test.each([
    ["comes late", false, async ({ browser }: Line) => browser.pass(8_000)],
    ["stands still before it starts", false, async ({ browser, sound }: Line) => {
      await browser.pass(1_000);
      sound.trickle();
      await browser.pass(7_000);
    }],
    ["stops midway", true, async ({ browser, sound }: Line) => {
      await browser.pass(9_000);
      sound.stall();
      await browser.pass(STILL_MS + 1_000);
    }],
    ["is frozen with its tab midway", true, async ({ browser, tab }: Line) => {
      await browser.pass(2_000);
      tab.freeze();
      await browser.pass(60_000);
      expect(browser.aloud()).toEqual([]);
      tab.thaw();
    }]
  ])("plays to its end where it %s", async (_how, comes, meets) => {
    const line = await lineAlone(comes);
    const { browser, tab, sound } = line;

    await meets(line);
    expect(tab.desk.playing()).toBe("briefing:7");

    sound.arrive();
    await settled();
    expect(browser.aloud()).toEqual(["7"]);

    await browser.pass(TALK_AWAY_MS);
    expect(browser.aloud()).toEqual(["7"]);

    await browser.end();
    expect(tab.desk.playing()).toBeNull();
  });

  test("that gave its turn up is dropped once it has waited a while for another tab's voice again", async () => {
    const { browser, tab, sound, other } = await lineAlone(false);

    void other.desk.hear(heardOf(1, 1));
    await browser.pass(8_000);
    expect(browser.aloud()).toEqual(["1"]);

    sound.arrive();
    await settled();
    await browser.pass(TALK_WAIT_MS - 1);
    expect(tab.desk.playing()).toBe("briefing:7");

    await browser.pass(1);
    expect(tab.desk.playing()).toBeNull();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("that stayed away before its tab froze plays on where it comes back to that tab", async () => {
    const { browser, tab, other } = await lineAlone(false);

    other.leave();
    await browser.pass(STILL_MS + 1_000);
    tab.at.coming = { flows: true, ready: true };
    tab.freeze();
    await browser.pass(1_000);
    tab.thaw();
    await browser.pass(2 * CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["7"]);

    await browser.pass(TALK_AWAY_MS);
    expect(browser.aloud()).toEqual(["7"]);
  });

  test("that never comes holds up neither another tab nor, for long, the next line of its own", async () => {
    const { browser, tab, other } = await lineAlone(false);

    tab.at.coming = { flows: true, ready: true };
    sayLine(tab, 8);
    void other.desk.hear(heardOf(1, 1));
    await browser.pass(STILL_MS);
    expect(browser.aloud()).toEqual(["1"]);

    await browser.end();
    await browser.pass(TALK_AWAY_MS - BRIEFING_SETTLE_MS - BRIEFING_PAUSE_MS - 1);
    expect(tab.desk.playing()).toBe("briefing:7");
    expect(tab.desk.queued()).toEqual(["briefing:8"]);

    await browser.pass(1 + BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["8"]);
  });
});

describe("the trial voice", () => {
  test("shows that it waits while another tab plays, and plays in its turn", async () => {
    const browser = standInBrowser();

    browser.open();
    await browser.tell(1, 1);

    const second = browser.open();

    second.desk.trial("trial", "/settings");
    expect(second.shown()).toMatchObject({ key: BRIEFING_TRIAL_KEY, phase: "waiting" });

    await browser.end();
    expect(browser.aloud()).toEqual(["trial"]);
    expect(second.shown()?.phase).toBe("playing");
  });

  test("is told as waiting behind its own tab's briefing, and is taken out alone", async () => {
    const { browser, first } = await oneRoom();

    first.desk.trial("trial", "/settings");
    expect(first.queued()).toEqual(["briefing:2", BRIEFING_TRIAL_KEY]);

    first.desk.dropTrial();
    expect(first.queued()).toEqual(["briefing:2"]);
    expect(browser.aloud()).toEqual(["1"]);

    await browser.end();
    expect(first.queued()).toEqual([]);
  });

  test("plays by the press that asked for it, though its turn comes later", async () => {
    const { browser, second } = await twoTabs();

    second.shown()?.stop();
    Object.assign(second.at, { needsPress: true, pressing: true });
    second.desk.trial("trial", "/settings");
    second.at.pressing = false;
    await browser.end();

    expect(browser.aloud()).toEqual(["trial"]);
  });
});

describe("a tab that takes over what another offers", () => {
  // The first tab, paused on briefing 1, has offered briefing 2 from before its trial voice to a second one that thaws
  // 200 ms later, and has just lost it; the second has another 100 ms to go before it takes it.
  async function yielding() {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    second.freeze();
    first.desk.trial("trial", "/");
    first.shown()?.pause();
    await settled();
    await browser.pass(200);
    second.thaw();
    await settled();
    await browser.pass(200);
    expect(first.queued()).toEqual([BRIEFING_TRIAL_KEY]);

    return { browser, first, second };
  }

  test.each([
    ["at once where it closes", (tab: Tab) => tab.leave(), 0],
    ["at once where it freezes", (tab: Tab) => tab.freeze(), 0],
    ["where it ends without a word", (tab: Tab) => tab.vanish(), TAKEN_MS]
  ])("leaves it at its place in the tab that offered it, %s before it takes it", async (_how, go, unheard) => {
    const { browser, first, second } = await yielding();

    go(second);
    await settled();
    // Come back, it is offered once more, as the second tab said it was free, and nobody claims it.
    await browser.pass(unheard + 3 * CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:2", BRIEFING_TRIAL_KEY]);

    first.shown()?.play();
    await settled();
    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
    await browser.end();
    expect(browser.starts(2)).toBe(1);
  });

  test("is left it however slowly it takes it, as a hidden tab may", async () => {
    const { browser, first } = await oneRoom();
    const second = browser.open();

    second.at.slowest = 1_000;
    first.shown()?.pause();
    await settled();
    await browser.pass(1_000);

    expect(browser.aloud()).toEqual(["2"]);
    expect(second.desk.playing()).toBe("briefing:2");
    expect(first.queued()).toEqual([]);
    await browser.end();
    expect(browser.starts(2)).toBe(1);
  });

  test("holds up nothing else in the tab that offered it once it has taken it", async () => {
    const { browser, first } = await yielding();

    await browser.pass(100);
    expect(browser.aloud()).toEqual(["2"]);

    first.sounds[0]?.fail();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(first.shown()).toMatchObject({ key: BRIEFING_TRIAL_KEY, phase: "waiting" });
  });

  test("plays it alone where it stays", async () => {
    const { browser, first } = await yielding();

    await browser.pass(TAKEN_MS + CLAIM_MS);

    expect(browser.aloud()).toEqual(["2"]);
    expect(first.queued()).toEqual([BRIEFING_TRIAL_KEY]);
    await browser.end();
    expect(browser.starts(2)).toBe(1);
  });
});

// A briefing told by its first sound, as the engine tells one it is still making.
function soundingOf(id: number, chatId: number): HeardBriefing {
  return { ...heardOf(id, chatId), sounding: true };
}

// Every tab hears the end of a briefing, as one that ended done and may play too where it ended so.
function tellEnd(tabs: Tab[], id: number, state = "done"): void {
  for (const { desk } of tabs) {
    desk.ended({ id, state });
    if (state === "done") void desk.hear(heardOf(id, 1));
  }
}

describe("a briefing cut off by an engine starting again before it told its end", () => {
  // Briefing 1 sounds in the first of the tabs as its stream breaks, with those named behind it.
  async function cutOff({ locked = true, others = 0, behind = [] as number[], before = (_: Tab): void => undefined } = {}) {
    const browser = standInBrowser(locked);
    const tabs = Array.from({ length: 1 + others }, () => browser.open());
    const first = tabs[0]!;

    before(first);
    for (const { desk } of tabs) void desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    for (const id of behind) await browser.tell(id, 1);
    first.sounds[0]?.fail();
    await settled();

    return { browser, tabs, first };
  }

  test("stands paused without a notice, and plays by itself, in its tab alone, once its end is told done", async () => {
    const { browser, tabs, first } = await cutOff({ others: 1 });

    expect(browser.aloud()).toEqual([]);
    expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });

    tellEnd(tabs, 1);
    await browser.pass(BRIEFING_PAUSE_MS + CLAIM_MS);
    expect(browser.aloud()).toEqual(["1"]);
    expect(first.desk.playing()).toBe("briefing:1");

    await browser.end();
    tellEnd(tabs, 1);
    await browser.pass(CLAIM_MS);
    expect([tabs.map((tab) => tab.shown()), first.failures(), browser.starts(1)]).toEqual([[null, null], 0, 2]);
  });

  test.each([["with", true], ["without", false]])("lets what waits behind it play meanwhile, and follows it, in a browser %s locks", async (_, locked) => {
    const { browser, tabs, first } = await cutOff({ locked, behind: [2] });

    await browser.pass(BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["2"]);
    expect(first.queued()).toEqual(["briefing:1"]);

    tellEnd(tabs, 1);
    expect(browser.aloud()).toEqual(["2"]);
    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test.each([["failed", 1], ["stopped", 0]])("goes once its end is told %s, with a notice only of a failure", async (state, notices) => {
    for (const behind of [[], [2]]) {
      const { browser, tabs, first } = await cutOff({ behind });

      await browser.pass(BRIEFING_PAUSE_MS);
      tellEnd(tabs, 1, state);
      tellEnd(tabs, 1, state);
      await settled();

      expect([first.desk.playing(), first.queued()]).toEqual([behind.length > 0 ? "briefing:2" : null, []]);
      expect(first.failures()).toBe(notices);
    }
  });

  test("starts over at once where its end was told before its sound broke, and only once", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    void tab.desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    tellEnd([tab], 1);
    tab.sounds[0]?.fail();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["1"]);
    expect(tab.failures()).toBe(0);

    tab.sounds.at(-1)?.fail();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect([tab.shown(), tab.failures(), browser.starts(1)]).toEqual([null, 1, 2]);
  });

  test("ends with a notice where its sound broke after its end was told failed", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    void tab.desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    tellEnd([tab], 1, "failed");
    tab.sounds[0]?.fail();
    expect([tab.shown(), tab.failures()]).toEqual([null, 1]);
  });

  test("is not heard again where it had played to its end", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    void tab.desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    tab.sounds[0]?.end();
    tab.sounds[0]?.fail();
    tellEnd([tab], 1);
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect([tab.shown(), browser.starts(1)]).toEqual([null, 1]);
  });

  test.each([["with", true], ["without", false]])("stands for a press where its end is never told, also after one that came too early, which it tells once, in a browser %s locks", async (_, locked) => {
    const { browser, first } = await cutOff({ locked });
    const sound = first.sounds[0]!;

    first.shown()?.play();
    await settled();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect(first.failures()).toBe(1);

    sound.fails = false;
    first.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test.each([["before", true], ["after", false]])("stays for a press where it was paused as its sound broke %s its end was told", async (_, early) => {
    const browser = standInBrowser();
    const tab = browser.open();
    const breaks = (): void => tab.sounds[0]?.fail();

    void tab.desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    tab.shown()?.pause();
    await settled();
    if (early) breaks();
    tellEnd([tab], 1);
    if (!early) breaks();
    await browser.pass(BRIEFING_PAUSE_MS + CLAIM_MS);
    expect([tab.shown()?.phase, tab.failures(), browser.starts(1)]).toEqual(["paused", 0, 1]);

    tab.sounds[0]!.fails = false;
    tab.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test("goes by without a sound on a muted device", async () => {
    const { browser, tabs, first } = await cutOff({ before: (tab) => (tab.at.muted = true) });

    tellEnd(tabs, 1);
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(first.sounds.map(({ muted, started }) => [muted, started])).toEqual([[true, 1], [true, 1]]);
    expect(first.failures()).toBe(0);
  });

  // A muted tab's briefings 1 and 2, both cut off. A few more sounds break where the tab goes on loading them.
  async function mutedCuts(locked: boolean) {
    const browser = standInBrowser(locked);
    const tab = browser.open();

    tab.at.muted = true;
    for (const id of [1, 2]) void tab.desk.hear(soundingOf(id, 1));
    await browser.pass(CLAIM_MS);
    expect([tab.shown()?.key, tab.queued()]).toEqual(["briefing:1", ["briefing:2"]]);

    for (let breaks = 0; breaks < 6; breaks += 1) {
      const sound = tab.sounds.at(-1)!;

      if (!sound.paused) sound.fail();
      await browser.pass(BRIEFING_PAUSE_MS);
    }

    return { browser, tab };
  }

  test.each([["with", true], ["without", false]])("is not loaded again on a muted device before its end is told, where another one was cut off too, in a browser %s locks", async (_, locked) => {
    const { browser, tab } = await mutedCuts(locked);

    // Each played once until it was cut off, and briefing 1 stands again without having been played.
    expect(tab.sounds.map(({ id, started }) => [id, started])).toEqual([["1", 1], ["2", 1], ["1", 0]]);
    expect(tab.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });
    expect([tab.queued(), tab.failures()]).toEqual([["briefing:2"], 0]);

    for (const id of [1, 2]) tellEnd([tab], id);
    await settled();
    for (const id of ["1", "2"]) {
      expect(tab.sounds.filter(({ paused }) => !paused).map((sound) => [sound.id, sound.muted])).toEqual([[id, true]]);
      tab.sounds.at(-1)!.end();
      await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    }
    expect([tab.shown(), tab.failures(), browser.starts(1), browser.starts(2)]).toEqual([null, 0, 2, 2]);
  });

  test("plays by a press on a muted device, where another one was cut off too", async () => {
    const { tab } = await mutedCuts(true);

    tab.shown()?.play();
    await settled();
    expect(tab.shown()).toMatchObject({ key: "briefing:1", phase: "playing" });
    expect(tab.sounds.at(-1)).toMatchObject({ id: "1", muted: true, started: 1 });
  });

  test("stays for a press where a live talk is on or it has grown old as its end is told", async () => {
    for (const held of [async (_: Browser, tab: Tab) => talk(tab, true), async (browser: Browser) => await browser.pass(BRIEFING_SHOWN_MS)]) {
      const { browser, tabs, first } = await cutOff();

      await held(browser, first);
      tellEnd(tabs, 1);
      talk(first, false);
      await browser.pass(BRIEFING_PAUSE_MS);
      expect(first.shown()).toMatchObject({ key: "briefing:1", phase: "paused" });

      first.sounds[0]!.fails = false;
      first.shown()?.play();
      await settled();
      expect(browser.aloud()).toEqual(["1"]);
    }
  });

  test.each([
    ["closes", (tab: Tab) => tab.leave()],
    ["freezes", (tab: Tab) => tab.freeze()]
  ])("is for another tab where its own %s before its end is told", async (_, go) => {
    const { browser, tabs, first } = await cutOff({ others: 1 });
    const second = tabs[1]!;

    second.at.coming = { flows: false, ready: false };
    go(first);
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(second.desk.playing()).toBe("briefing:1");

    second.sounds[0]?.fail();
    second.at.coming = { flows: true, ready: true };
    await settled();
    tellEnd([second], 1);
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["1"]);
    expect(second.failures()).toBe(0);
  });

  // A talk and the player's leave of its page left briefings 2, still sounding, and 3 paused, and the end of 2 was missed.
  async function endMissed(locked: boolean) {
    const browser = standInBrowser(locked);
    const page = standInPage();
    const player = browser.open(false, page);

    await browser.tell(1, 1);
    void player.desk.hear(soundingOf(2, 1));
    await browser.pass(CLAIM_MS);
    await browser.tell(3, 1);
    talk(player, true);
    player.unmount();
    await settled();

    const tab = browser.open(true, page);

    await settled();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    talk(tab, false);
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(tab.queued()).toEqual(["briefing:3"]);

    return { browser, tab };
  }

  async function press(browser: Browser, tab: Tab): Promise<void> {
    tab.shown()?.play();
    await settled();
    await browser.pass(BRIEFING_PAUSE_MS);
  }

  test.each([["gives no sound", 0], ["breaks after a moment", 1]])("keeps nothing from being pressed where its end was missed and a press %s", async (_, sounded) => {
    const { browser, tab } = await endMissed(true);
    const sound = tab.sounds.at(-1)!;

    sound.fails = sounded === 0;
    await press(browser, tab);
    if (sounded > 0) sound.fail();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(tab.shown()).toMatchObject({ key: "briefing:3", phase: "paused" });
    expect(tab.queued()).toEqual(["briefing:2"]);
    expect(tab.failures()).toBe(1 - sounded);

    await press(browser, tab);
    expect(browser.aloud()).toEqual(["3"]);
    await browser.end();
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
  });

  test.each([["with", true], ["without", false]])("gives its place to another one cut off as a press gives no sound, in a browser %s locks", async (_, locked) => {
    const { browser, first } = await cutOff({ locked });

    void first.desk.hear(soundingOf(2, 1));
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    first.sounds.at(-1)?.fail();
    expect([first.shown()?.key, first.queued()]).toEqual(["briefing:1", ["briefing:2"]]);

    first.sounds.at(-1)!.fails = true;
    await press(browser, first);
    expect([first.shown()?.key, first.queued(), first.failures()]).toEqual(["briefing:2", ["briefing:1"], 1]);
  });

  test("plays ahead of what stands paused once its end is told after all", async () => {
    const { browser, tab } = await endMissed(true);

    tab.sounds.at(-1)!.fails = true;
    await press(browser, tab);
    expect(tab.shown()?.key).toBe("briefing:3");

    tellEnd([tab], 2);
    await settled();
    expect(browser.aloud()).toEqual(["2"]);
    expect(tab.queued()).toEqual(["briefing:3"]);
  });

  test("lets go of what waits behind it, with a notice, where it was paused, its end was told done and a press gives no sound", async () => {
    const browser = standInBrowser(false);
    const tab = browser.open();

    void tab.desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    await browser.tell(2, 1);
    tab.shown()?.pause();
    await settled();
    tellEnd([tab], 1);
    tab.sounds[0]?.fail();
    expect([tab.shown()?.phase, tab.failures()]).toEqual(["paused", 0]);

    tab.at.coming = { flows: false, ready: false };
    await press(browser, tab);
    tab.at.coming = { flows: true, ready: true };
    tab.sounds.at(-1)?.fail();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(tab.failures()).toBe(1);
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("tells a press that gives no sound once, though the sound and its play both tell the failure", async () => {
    const { browser, first } = await cutOff();
    const sound = first.sounds[0]!;

    sound.fails = false;
    sound.stall();
    await press(browser, first);
    sound.fail();
    sound.fail();
    await settled();
    expect(first.failures()).toBe(1);
  });

  test("stays for a press where a pressed one was paused again before it sounded and its sound broke", async () => {
    const browser = standInBrowser(false);
    const tab = browser.open();

    void tab.desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    tab.shown()?.pause();
    await settled();
    tellEnd([tab], 1);
    tab.sounds[0]?.stall();
    tab.shown()?.play();
    await settled();
    tab.shown()?.pause();
    await settled();
    tab.sounds[0]?.fail();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect([tab.shown()?.phase, tab.failures(), browser.starts(1)]).toEqual(["paused", 0, 1]);
  });

  test("goes with a notice where it is a talk's line, which has no player to stay in", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    tab.at.talk = true;
    void tab.desk.hear({ ...soundingOf(1, 1), speech: true });
    await browser.pass(CLAIM_MS);
    tab.sounds[0]?.fail();
    expect([tab.desk.playing(), tab.failures()]).toEqual([null, 1]);
  });

  test("plays on where it was pressed and sounds as its end is told", async () => {
    const { browser, tabs, first } = await cutOff();

    first.sounds[0]!.fails = false;
    await press(browser, first);
    tellEnd(tabs, 1);
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["1"]);
    expect(first.sounds).toHaveLength(1);
  });

  test("plays by itself after the one ahead of it where its end is told while it is offered to the other tabs", async () => {
    const { browser, tabs, first } = await cutOff({ behind: [2] });

    await browser.pass(BRIEFING_PAUSE_MS);
    first.shown()?.pause();
    await settled();
    expect(first.queued()).toEqual([]);
    tellEnd(tabs, 1);
    await browser.pass(CLAIM_MS);
    expect(first.queued()).toEqual(["briefing:1"]);

    await press(browser, first);
    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
  });

  test.each([["before", true], ["after", false]])("stays for a press where it was paused, though loading it fails again %s its end is told", async (_, early) => {
    const browser = standInBrowser();
    const tab = browser.open();
    const loadFails = (): void => tab.sounds.at(-1)?.fail();

    void tab.desk.hear(soundingOf(1, 1));
    await browser.pass(CLAIM_MS);
    tab.shown()?.pause();
    await settled();
    loadFails();
    if (early) loadFails();
    tellEnd([tab], 1);
    if (!early) loadFails();
    await browser.pass(BRIEFING_PAUSE_MS + CLAIM_MS);
    expect([tab.shown()?.phase, tab.failures(), browser.starts(1)]).toEqual(["paused", 0, 1]);
  });

  test.each([
    ["another tab handed it over", async (browser: Browser, first: Tab) => {
      const second = browser.open();

      first.leave();
      await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);

      return second;
    }],
    ["a freeze stopped it", async (browser: Browser, first: Tab) => {
      first.sounds[0]?.end();
      await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
      first.freeze();
      first.thaw();
      await browser.pass(BRIEFING_PAUSE_MS);

      return first;
    }]
  ])("stays for a press where %s and its sound breaks after its end was told", async (_, moved) => {
    const browser = standInBrowser();
    const first = browser.open();

    await browser.tell(1, 1);
    void first.desk.hear(soundingOf(2, 1));
    await browser.pass(CLAIM_MS);

    const tab = await moved(browser, first);

    expect(browser.aloud()).toEqual(["2"]);
    tellEnd([tab], 2);
    tab.sounds.at(-1)?.fail();
    await browser.pass(BRIEFING_PAUSE_MS);
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect([tab.failures(), browser.starts(2)]).toEqual([0, tab === first ? 2 : 1]);
  });

  test("is as any other where it comes back from another tab, which its end told failed does not cut short", async () => {
    const { browser, tabs, first } = await cutOff({ others: 1 });
    const second = tabs[1]!;

    second.at.coming = { flows: false, ready: false };
    first.freeze();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    first.thaw();
    expect(second.desk.playing()).toBe("briefing:1");
    second.leave();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect([first.desk.playing(), browser.aloud()]).toEqual(["briefing:1", ["1"]]);

    tellEnd([first], 1, "failed");
    expect([browser.aloud(), first.failures()]).toEqual([["1"], 0]);
  });

  test("is ended by a stop of its room", async () => {
    const { browser, tabs, first } = await cutOff();

    first.desk.silence({ chatId: 1, at: NOW });
    tellEnd(tabs, 1);
    await browser.pass(BRIEFING_PAUSE_MS + CLAIM_MS);
    expect([first.shown(), browser.starts(1)]).toEqual([null, 1]);
  });
});

describe("a tab that closes", () => {
  test("leaves what is being claimed to the others", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    for (const { desk } of [first, second]) void desk.hear(heardOf(1, 1));
    await browser.pass(100);
    first.leave();
    await browser.pass(CLAIM_MS);

    expect(browser.aloud()).toEqual(["1"]);
    expect(first.sounds).toEqual([]);
    expect(second.sounds).toHaveLength(1);
  });

  test("starts nothing it had claimed while it still asked about the live talk", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    tab.at.answersIn = 1_000;
    sayLine(tab, 7);
    await browser.pass(CLAIM_MS + 100);
    tab.leave();
    await browser.pass(1_000);

    expect(tab.sounds).toEqual([]);
  });

  test("hands on what nobody has heard, once and in order, and not the one it was playing", async () => {
    const { browser, first, second } = await twoTabs();

    await browser.tell(3, 1);
    await browser.tell(4, 1);
    first.leave();
    await settled();
    await browser.pass(BRIEFING_PAUSE_MS);

    expect(second.desk.queued()).toEqual(["briefing:3", "briefing:4"]);
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    await browser.end();
    expect(browser.aloud()).toEqual(["4"]);
    expect([1, 2, 3, 4].map(browser.starts)).toEqual([1, 1, 1, 1]);
  });

  test("hands on the one still waiting for its turn", async () => {
    const { browser, first, second } = await twoTabs();

    second.leave();
    await settled();
    await browser.pass(CLAIM_MS);

    expect(first.desk.queued()).toEqual(["briefing:2"]);
  });

  test.each([
    ["hands on", "briefing:2", () => undefined],
    ["hands on nothing, once listening is stopped, of", undefined, (tab: Tab) => tab.shown()?.stop()]
  ])("%s what has grown old while the others still leave it to that tab", async (_how, left, before) => {
    const { browser, first } = await oneRoom();

    await browser.pass(BRIEFING_SHOWN_MS);

    const second = browser.open();

    first.shown()?.pause();
    await settled();
    await browser.pass(100);
    before(first);
    first.leave();
    await browser.pass(CLAIM_MS);

    expect(browser.aloud()).toEqual([]);
    expect(second.shown()?.key).toBe(left);
  });

  test("is heard only in words that read as briefings", () => {
    const heard = heardOf(1, 1);

    expect(offerOf({ offer: "tab-0:1", left: [heard, { ...heard, id: "1" }, null] })).toEqual({ offer: "tab-0:1", left: [heard], stays: false });
    expect(offerOf({ offer: "tab-0:1", left: [soundingOf(1, 1), { ...heard, sounding: 1 }] })?.left).toEqual([soundingOf(1, 1)]);
    expect(offerOf({ offer: "tab-0:1", left: [], stays: true })).toEqual({ offer: "tab-0:1", left: [], stays: true });
    expect(offerOf([heard])).toBeNull();
  });
});

describe("a player taken off its page and put back", () => {
  // A player that plays briefing 1 with briefings 2 and 3 waiting is taken off its page.
  async function takenOff(locked = true, between: (page: ReturnType<typeof standInPage>) => void = () => undefined) {
    const browser = standInBrowser(locked);
    const page = standInPage();
    const player = browser.open(false, page);

    await browser.tell(1, 1);
    await browser.tell(2, 1);
    await browser.tell(3, 1);
    await settled();
    between(page);

    return { browser, page, player };
  }

  test.each([["with", true], ["without", false]])("plays on what waited, in order, in a browser %s locks", async (_, locked) => {
    const { browser, page, player } = await takenOff(locked);

    player.unmount();
    await settled();
    expect(browser.aloud()).toEqual([]);

    browser.open(false, page);
    await settled();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["2"]);
    await browser.end();
    expect(browser.aloud()).toEqual(["3"]);
    await browser.end();
    expect([1, 2, 3].map(browser.starts)).toEqual([1, 1, 1]);
  });

  test("leaves what waited to another tab that took it meanwhile", async () => {
    const { browser, page, player } = await takenOff();
    const other = browser.open();

    player.unmount();
    await settled();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);

    const back = browser.open(false, page);

    await settled();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["2"]);
    expect(other.queued()).toEqual(["briefing:3"]);
    expect(back.shown()).toBeNull();
  });

  test("plays nothing that waited longer than it is kept", async () => {
    const { browser, page, player } = await takenOff();

    player.unmount();
    await settled();
    await browser.pass(LEFT_KEPT_MS + 1);

    const back = browser.open(false, page);

    await settled();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(back.shown()).toBeNull();
  });

  test.each([
    ["signed out", null],
    ["signed in as another", "8"]
  ])("hands nothing on, to this page or another tab, once the page is %s", async (_, reader) => {
    const { browser, page, player } = await takenOff(true, ({ signIn }) => signIn(reader));
    const other = browser.open();

    player.unmount();
    await settled();

    const back = browser.open(false, page);

    await settled();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect([other.shown(), back.shown()]).toEqual([null, null]);
  });

  test("plays nothing another reader left, who signed out after the player was taken off", async () => {
    const { browser, page, player } = await takenOff();

    player.unmount();
    await settled();
    page.signIn("8");

    const back = browser.open(false, page);

    await settled();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(back.shown()).toBeNull();
  });
});

// A tab holding briefing 2 of room 1, which waited longer than a briefing is shown in a tab that has closed.
async function oldOne(of: (tab: Tab) => void = () => undefined) {
  const { browser, first } = await oneRoom();

  await browser.pass(BRIEFING_SHOWN_MS);

  const tab = browser.open();

  of(tab);
  first.leave();
  await browser.pass(BRIEFING_PAUSE_MS);

  return { browser, tab };
}

describe("an old briefing a closed tab left", () => {
  test("stands paused, and plays once it is pressed", async () => {
    const { browser, tab } = await oldOne();

    expect(browser.aloud()).toEqual([]);
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });

    tab.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);

    await browser.tell(3, 1);
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["3"]);
  });

  test("makes way at once for a new one, and stands again after it, still paused", async () => {
    const { browser, tab } = await oldOne();

    await browser.tell(3, 3);
    expect(browser.aloud()).toEqual(["3"]);
    expect(tab.queued()).toEqual(["briefing:2"]);

    await browser.tell(4, 4);
    expect(tab.queued()).toEqual(["briefing:4", "briefing:2"]);

    await browser.end();
    await browser.end();
    expect(browser.aloud()).toEqual([]);
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
    expect(browser.starts(2)).toBe(0);
  });

  test("keeps its room for no new one, which comes to the tab looked at", async () => {
    const { browser, tab } = await oldOne();
    const looked = browser.open();

    browser.look(looked);
    await browser.tell(3, 1);

    expect(looked.desk.playing()).toBe("briefing:3");
    expect(tab.desk.playing()).toBe("briefing:2");
  });

  test("stays paused where its tab freezes and it comes back", async () => {
    const { browser, tab } = await oldOne();

    tab.freeze();
    await browser.pass(60_000);
    tab.thaw();
    await browser.pass(2 * CLAIM_MS + BRIEFING_PAUSE_MS);

    expect(browser.aloud()).toEqual([]);
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });
  });

  test("goes by without a sound on a muted device", async () => {
    const { tab } = await oldOne((opened) => (opened.at.muted = true));

    expect(tab.sounds.map((sound) => [sound.id, sound.muted, sound.paused])).toEqual([["2", true, false]]);
  });

  test("stands paused through a live talk of its tab, also where its place comes up in it, and is there afterwards", async () => {
    const { browser, tab } = await oldOne((opened) => (opened.at.talking = true));

    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });

    await browser.tell(3, 3);
    expect(tab.sounds.at(-1)).toMatchObject({ id: "3", muted: true, paused: false });
    tab.sounds.at(-1)?.end();
    await settled();
    await browser.pass(BRIEFING_SETTLE_MS + BRIEFING_PAUSE_MS);
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });

    tab.at.talking = false;
    tab.desk.followMute();
    await settled();
    expect(browser.starts(2)).toBe(0);
    expect(tab.shown()).toMatchObject({ key: "briefing:2", phase: "paused" });

    tab.shown()?.play();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("leaves its tab free for a new one another tab has waiting, which plays ahead of it as the tab is shown", async () => {
    const { browser, tab } = await oldOne();
    const other = browser.open();

    browser.look(other);
    await browser.tell(3, 3);
    await browser.tell(4, 3);
    other.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);
    expect(other.queued()).toEqual(["briefing:4"]);

    browser.look(tab);
    tab.show();
    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["4"]);
    expect(tab.queued()).toEqual(["briefing:2"]);
  });

  test("does not leave its tab free while a live talk is on there, so what another tab has waiting stays until after it", async () => {
    const { browser, tab } = await oldOne();
    const other = browser.open();

    browser.look(other);
    await browser.tell(3, 3);
    await browser.tell(4, 3);
    other.shown()?.pause();
    await settled();
    await browser.pass(CLAIM_MS);

    browser.look(tab);
    tab.at.talking = true;
    tab.show();
    await browser.pass(CLAIM_MS);
    expect(other.queued()).toEqual(["briefing:4"]);

    tab.at.talking = false;
    tab.show();
    await browser.pass(CLAIM_MS);
    expect(browser.aloud()).toEqual(["4"]);
  });

  test("is dropped where it is a live talk's line, which has no player to stand in", async () => {
    const { browser, first } = await oneRoom();

    sayLine(first, 7);
    await browser.pass(BRIEFING_SHOWN_MS);
    first.desk.silence({ chatId: 1, at: NOW });

    const second = browser.open();

    second.at.talk = true;
    first.leave();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(second.sounds).toEqual([]);
  });
});

describe("the log of what the browser has played", () => {
  test("keeps a briefing seven days", () => {
    const raw = JSON.stringify({ kept: NOW - HEARD_KEPT_MS, gone: NOW - HEARD_KEPT_MS - 1 });

    expect(keptHeard(raw, NOW)).toEqual({ kept: NOW - HEARD_KEPT_MS });
  });

  test("is not needed for one tab to play a briefing it hears of twice only once", async () => {
    const browser = standInBrowser();
    const tab = browser.open();

    browser.keepNothing();
    tab.at.answersIn = 1_000;
    sayLine(tab, 7);
    void tab.desk.hear(heardOf(1, 1));
    await browser.pass(CLAIM_MS + 100);
    void tab.desk.hear(heardOf(1, 1));
    await browser.pass(1_000);
    expect(browser.aloud()).toEqual(["7"]);

    await browser.end();
    expect(browser.aloud()).toEqual(["1"]);
    expect(tab.queued()).toEqual([]);

    await browser.end();
    await browser.tell(1, 1);
    expect(browser.starts(1)).toBe(1);
  });

  test("is not needed for one tab to play once what another tab handed over, though the stream tells of it again", async () => {
    const browser = standInBrowser();
    const first = browser.open();

    browser.keepNothing();
    await browser.tell(1, 1);
    await browser.tell(2, 1);

    const second = browser.open();

    first.leave();
    await browser.pass(CLAIM_MS + BRIEFING_PAUSE_MS);
    expect(browser.aloud()).toEqual(["2"]);

    await browser.end();
    await browser.tell(2, 1);
    expect(browser.aloud()).toEqual([]);
    expect(second.shown()).toBeNull();
    expect(browser.starts(2)).toBe(1);
  });

  test("is not needed for a tab that was frozen to leave alone what another tab played before it closed", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    browser.keepNothing();
    second.freeze();
    void first.desk.hear(heardOf(1, 1));
    await browser.pass(CLAIM_MS);
    await browser.end();
    first.leave();

    second.thaw();
    void second.desk.hear(heardOf(1, 1));
    await browser.pass(2 * CLAIM_MS);
    expect(browser.starts(1)).toBe(1);
  });

  test("keeps the newest where there are too many", () => {
    const all = Array.from({ length: HEARD_KEPT + 1 }, (_, age) => [`briefing:${age}`, NOW - age] as const);
    const kept = keptHeard(JSON.stringify(Object.fromEntries(all)), NOW);

    expect(kept).toEqual(Object.fromEntries(all.slice(0, HEARD_KEPT)));
  });
});

describe("a muted device", () => {
  test("plays its briefing silently without waiting, and one unmuted under another tab's voice waits", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    await browser.tell(1, 1);
    second.at.muted = true;
    browser.look(second);
    await browser.tell(2, 2);

    expect(second.sounds[0]?.paused).toBe(false);
    expect(browser.aloud()).toEqual(["1"]);

    second.at.muted = false;
    second.desk.followMute();
    await settled();
    expect(browser.aloud()).toEqual(["1"]);

    first.at.muted = true;
    first.desk.followMute();
    await settled();
    expect(browser.aloud()).toEqual(["2"]);
  });
});

describe("the page's own sound", () => {
  test("keeps no room for the briefing behind it", async () => {
    const browser = standInBrowser();
    const first = browser.open();
    const second = browser.open();

    first.at.page = true;
    await browser.tell(1, 1);
    expect(first.shown()?.phase).toBe("paused");

    browser.look(second);
    await browser.tell(2, 1);
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("holds back a briefing whose turn has come, which keeps no turn meanwhile", async () => {
    const { browser, second } = await twoTabs();
    const third = browser.open();

    browser.look(third);
    await browser.tell(3, 3);
    second.at.page = true;
    await browser.end();
    expect(browser.aloud()).toEqual(["3"]);

    second.at.page = false;
    second.desk.resume();
    await browser.end();
    expect(browser.aloud()).toEqual(["2"]);
  });

  test("gives way to a briefing pressed for while it waited its turn", async () => {
    const { browser, second } = await twoTabs();

    second.at.page = true;
    second.shown()?.play();
    await browser.end();

    expect(browser.aloud()).toEqual(["2"]);
  });
});
