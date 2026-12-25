import { describe, expect, test } from "bun:test";

// The briefing's player as it hears the voice engine (docs/briefing-player.md): only a
// summary that ended done and is to come to the player comes, and it starts by itself as it comes; a browser that
// refuses a sound nobody pressed for leaves it waiting for one press. One played to its end goes after a moment
// whatever paused it on the way, a briefing is played once, and stop-listening ends the one playing and all that wait
// behind it. The engine stopping a room's briefings, or every room's, silences that room's.


const { BRIEFING_TRIAL_KEY, BriefingDesk, briefingEndOfEvent, briefingOfEvent, briefingStopOfEvent } = await import("../app/domain/briefing");

import type { BriefingShown, BriefingSound, DeskDeps, SoundHandlers } from "../app/domain/briefing";
import type { EngineBriefing, EngineEvent } from "../app/domain/engine";

const NOW = 1_800_000_000_000;

const voice = (over: Partial<EngineBriefing> = {}): EngineBriefing => ({
  id: 7, chatId: 42, messageId: "548", kind: "summary", title: "a title", state: "done", plays: true,
  synthesisId: 3, soundAt: null, finishedAt: NOW - 1_000, ...over
});
const sounding = (over: Partial<EngineBriefing> = {}): EngineEvent => ({ kind: "briefing.sounding", at: NOW, data: voice({ state: "speaking", finishedAt: null, soundAt: NOW - 500, ...over }) });
const ended = (over: Partial<EngineBriefing> = {}): EngineEvent => ({ kind: "briefing.ended", at: NOW, data: voice(over) });

class StandInSound implements BriefingSound {
  paused = true;
  muted = false;
  ready = true;
  atEnd = false;
  played = 0;

  constructor(readonly src: string, readonly on: SoundHandlers) {}

  async play(): Promise<void> {
    this.played += 1;
    this.paused = false;
    this.on.playing();
  }

  pause(): void {
    const playing = !this.paused;

    this.paused = true;

    if (playing) this.on.paused();
  }

  release(): void {}

  position(): { at: number; length: number } | null {
    return { at: 3, length: 9 };
  }

  levels(): boolean {
    return false;
  }
}

// A sound the browser refuses to start until a press, as a browser that will not play a sound nobody pressed for does:
// the play it did not ask for is refused, and the one a press makes is taken.
class RefusingSound extends StandInSound {
  private refusals = 0;

  override async play(): Promise<void> {
    if (this.refusals > 0) return await super.play();

    this.refusals += 1;
    throw Object.assign(new Error("a sound nobody pressed for"), { name: "NotAllowedError" });
  }
}

// A sound whose length is not known yet, as one still being made is: its position answers none until it is.
class GrowingSound extends StandInSound {
  known = false;

  override position(): { at: number; length: number } | null {
    return this.known ? { at: 3, length: 9 } : null;
  }
}

type Desk = InstanceType<typeof BriefingDesk>;

function depsOf(
  shown: () => BriefingShown | null,
  write: (next: BriefingShown | null) => void,
  sound: (src: string, on: SoundHandlers) => BriefingSound,
  heard = new Set<string>(),
  pagePlaying: () => boolean = () => false,
  muted: () => boolean = () => false
): DeskDeps {
  return {
    t: (key: string) => key,
    shown: { read: shown, write },
    sound,
    src: (id) => `/api/briefings/${id}/sound`,
    players: () => [],
    pagePlaying,
    muted,
    talkHeld: async () => false,
    sounds: () => undefined,
    channel: () => null,
    log: { has: (key) => heard.has(key), add: (key) => void heard.add(key) },
    tab: "tab-a",
    rank: () => 0,
    now: () => NOW,
    wait: async () => undefined,
    failed: () => undefined
  };
}

function desk(): { desk: Desk; shown: () => BriefingShown | null; sounds: StandInSound[] } {
  let shown: BriefingShown | null = null;
  const sounds: StandInSound[] = [];
  const deps = depsOf(() => shown, (next) => (shown = next), (src, on) => {
    const sound = new StandInSound(src, on);

    sounds.push(sound);
    return sound;
  });

  return { desk: new BriefingDesk(deps), shown: () => shown, sounds };
}

function refusingDesk(): { desk: Desk; shown: () => BriefingShown | null } {
  let shown: BriefingShown | null = null;
  const deps = depsOf(() => shown, (next) => (shown = next), (src, on) => new RefusingSound(src, on));

  return { desk: new BriefingDesk(deps), shown: () => shown };
}

describe("what plays by itself", () => {
  test("is a summary that ended done and is to play by itself", () => {
    expect(briefingOfEvent(ended())).toEqual({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: "a title", speech: false, sounding: false });
    expect(briefingOfEvent(ended({ kind: "speech" }))?.speech).toBe(true);
    expect(briefingOfEvent(ended({ kind: "full" }))).toBeNull();
    expect(briefingOfEvent(ended({ plays: false }))).toBeNull();
    expect(briefingOfEvent(ended({ state: "failed" }))).toBeNull();
  });

  test("is one whose first sound stands, before it has ended, from the moment that sound stood", () => {
    expect(briefingOfEvent(sounding())).toEqual({ id: 7, chatId: 42, messageId: "548", at: NOW - 500, title: "a title", speech: false, sounding: true });
    expect(briefingOfEvent(sounding({ kind: "full" }))).toBeNull();
    expect(briefingOfEvent(sounding({ plays: false }))).toBeNull();
    expect(briefingOfEvent(sounding({ state: "failed" }))).toBeNull();
    expect(briefingOfEvent({ kind: "briefing.created", at: NOW, data: voice() })).toBeNull();
  });

  test("ends as the engine says, with a sound or without one", () => {
    expect(briefingEndOfEvent(ended())).toEqual({ id: 7, state: "done" });
    expect(briefingEndOfEvent(ended({ state: "failed", plays: false }))).toEqual({ id: 7, state: "failed" });
    expect(briefingEndOfEvent(sounding())).toBeNull();
  });
});

describe("the trial voice", () => {
  test("comes to the player playing by itself, leading back where it was tried, and once however often it is pressed", async () => {
    const held = desk();

    held.desk.trial("/briefing-trial.ogg", "/rooms/1?settings=briefing");
    held.desk.trial("/briefing-trial.ogg", "/rooms/1?settings=briefing");

    expect(held.sounds.map((one) => one.src)).toEqual(["/briefing-trial.ogg"]);
    expect(held.sounds[0]?.played).toBe(1);
    expect(held.shown()?.key).toBe(BRIEFING_TRIAL_KEY);
    expect(held.shown()?.phase).toBe("playing");
    expect(held.shown()?.to).toBe("/rooms/1?settings=briefing");
  });
});

function pageDesk(): { desk: Desk; shown: () => BriefingShown | null; sounds: StandInSound[]; page: (playing: boolean) => void } {
  let shown: BriefingShown | null = null;
  let playing = false;
  const sounds: StandInSound[] = [];
  const deps = depsOf(
    () => shown,
    (next) => (shown = next),
    (src, on) => {
      const sound = new StandInSound(src, on);

      sounds.push(sound);
      return sound;
    },
    new Set(),
    () => playing
  );

  return { desk: new BriefingDesk(deps), shown: () => shown, sounds, page: (next) => (playing = next) };
}

describe("the page's own sound", () => {
  test("a briefing that comes while the page plays waits, and plays when the page's sound stops", async () => {
    const held = pageDesk();

    held.page(true);
    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });

    // It is in the player, waiting for the page's sound rather than dropped, and nothing was started.
    expect(held.sounds.length).toBe(1);
    expect(held.sounds[0]?.played).toBe(0);
    expect(held.shown()?.key).toBe("briefing:7");
    expect(held.shown()?.phase).toBe("paused");

    held.page(false);
    held.desk.resume();
    await Promise.resolve();

    expect(held.sounds[0]?.played).toBe(1);
    expect(held.shown()?.phase).toBe("playing");
  });

  test("a briefing behind one already waiting plays as the page's sound stops", async () => {
    const held = pageDesk();

    held.page(true);
    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });
    await held.desk.hear({ id: 8, chatId: 42, messageId: "549", at: NOW - 1_000, title: null, speech: false });
    expect(held.desk.queued()).toEqual(["briefing:8"]);

    held.page(false);
    held.desk.resume();
    await Promise.resolve();

    expect(held.sounds[0]?.played).toBe(1);
    expect(held.desk.queued()).toEqual(["briefing:8"]);
  });

  test("a press plays the waiting briefing though the page's sound goes on", async () => {
    const held = pageDesk();

    held.page(true);
    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });

    held.shown()?.play();
    await Promise.resolve();

    expect(held.sounds[0]?.played).toBe(1);
    expect(held.shown()?.phase).toBe("playing");
  });

  test("the trial voice plays at its press though the page plays", () => {
    const held = pageDesk();

    held.page(true);
    held.desk.trial("/briefing-trial.ogg", "/rooms/1?settings=briefing");

    expect(held.sounds[0]?.played).toBe(1);
    expect(held.shown()?.phase).toBe("playing");
  });
});

// One of the page's own players, a video or a voice message, playing as the briefing comes.
class PagePlayer {
  paused = false;

  pause(): void {
    this.paused = true;
  }
}

// A desk on a device whose mute is the test's to set, beside the page's own sound and one of its players.
function mutedDesk(): {
  desk: Desk;
  shown: () => BriefingShown | null;
  sounds: StandInSound[];
  player: PagePlayer;
  mute: (next: boolean) => void;
  page: (playing: boolean) => void;
  talk: (on: boolean) => void;
} {
  let shown: BriefingShown | null = null;
  let muted = true;
  let talking = false;
  let playing = false;
  const sounds: StandInSound[] = [];
  const player = new PagePlayer();
  const deps = depsOf(
    () => shown,
    (next) => (shown = next),
    (src, on) => {
      const sound = new StandInSound(src, on);

      sounds.push(sound);
      return sound;
    },
    new Set(),
    () => playing,
    () => muted
  );
  const desk = new BriefingDesk({ ...deps, players: () => [player], talking: () => talking });

  return {
    talk: (on) => {
      talking = on;
      desk.followMute();
    },
    desk,
    shown: () => shown,
    sounds,
    player,
    mute: (next) => {
      muted = next;
      desk.followMute();
    },
    page: (next) => (playing = next)
  };
}

describe("this device's mute", () => {
  test("plays a briefing that comes without a sound, behind nothing, pausing none of the page's players, and it goes at its end", async () => {
    const held = mutedDesk();

    held.page(true);
    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });

    expect(held.sounds[0]?.played).toBe(1);
    expect(held.sounds[0]?.muted).toBe(true);
    expect(held.shown()?.phase).toBe("playing");
    expect(held.shown()?.heard()).toBe(false);
    expect(held.player.paused).toBe(false);

    // Played to its end, where a sound reads paused, it goes.
    held.sounds[0]!.paused = true;
    held.sounds[0]?.on.ended();
    await settled();
    expect(held.shown()).toBeNull();
    expect(held.player.paused).toBe(false);
  });

  test("silences the briefing playing, which plays on; lifted, it is heard and takes the sound from the page's players", async () => {
    const held = mutedDesk();

    held.mute(false);
    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });
    expect(held.sounds[0]?.muted).toBe(false);

    // The reader starts a video under it, then mutes: the briefing goes on silently and the video plays on.
    held.player.paused = false;
    held.mute(true);
    expect(held.sounds[0]?.muted).toBe(true);
    expect(held.sounds[0]?.paused).toBe(false);
    expect(held.player.paused).toBe(false);

    held.mute(false);
    expect(held.sounds[0]?.muted).toBe(false);
    expect(held.shown()?.heard()).toBe(true);
    expect(held.player.paused).toBe(true);
  });

  test("starts the briefing held behind the page's own sound, silently", async () => {
    const held = mutedDesk();

    held.mute(false);
    held.page(true);
    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });
    expect(held.sounds[0]?.played).toBe(0);

    held.mute(true);
    await Promise.resolve();
    expect(held.sounds[0]?.played).toBe(1);
    expect(held.sounds[0]?.muted).toBe(true);
    expect(held.player.paused).toBe(false);
  });

  test("is matched while a live talk is on, which silences what plays by itself and leaves the trial voice aloud", async () => {
    const held = mutedDesk();

    held.mute(false);
    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });
    held.talk(true);
    expect(held.sounds[0]?.muted).toBe(true);

    held.talk(false);
    expect(held.sounds[0]?.muted).toBe(false);

    const pressed = mutedDesk();

    pressed.mute(false);
    pressed.talk(true);
    pressed.desk.trial("/briefing-trial.ogg", "/rooms/1?settings=briefing");
    expect(pressed.sounds[0]?.muted).toBe(false);
  });

  test("leaves the trial voice, asked for at a press, aloud", () => {
    const held = mutedDesk();

    held.desk.trial("/briefing-trial.ogg", "/rooms/1?settings=briefing");

    expect(held.sounds[0]?.played).toBe(1);
    expect(held.sounds[0]?.muted).toBe(false);
  });
});

describe("the player", () => {
  test("plays by itself as it comes, from its sound, leading to its line", async () => {
    const held = desk();

    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });

    expect(held.sounds[0]?.src).toBe("/api/briefings/7/sound");
    expect(held.sounds[0]?.played).toBe(1);
    expect(held.shown()?.to).toBe("/rooms/42?at=548");
    expect(held.shown()?.phase).toBe("playing");
  });

  test("waits for one press where the browser refuses a sound nobody pressed for, and that press starts it", async () => {
    const held = refusingDesk();

    await held.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });
    await Promise.resolve();

    expect(held.shown()?.phase).toBe("blocked");

    // The press is the gesture the browser asked for, and the same play is taken.
    held.shown()?.play();
    await Promise.resolve();

    expect(held.shown()?.phase).toBe("playing");
  });

  test("goes a moment after it played to its end, paused on the way or not, and stays where it was played again", async () => {
    const played = desk();

    await played.desk.hear({ id: 7, chatId: 42, messageId: "548", at: NOW - 1_000, title: null, speech: false });
    played.sounds[0]!.paused = true;
    played.sounds[0]!.on.ended();
    await Promise.resolve();
    await Promise.resolve();
    expect(played.shown()).toBeNull();

    // Paused before its end — by the reader, another player or the system — and played on, it goes all the same.
    const paused = desk();

    await paused.desk.hear({ id: 8, chatId: 42, messageId: "549", at: NOW - 1_000, title: null, speech: false });
    paused.sounds[0]!.paused = true;
    paused.sounds[0]!.on.paused();
    expect(paused.shown()?.phase).toBe("paused");
    paused.sounds[0]!.paused = false;
    paused.sounds[0]!.on.playing();
    paused.sounds[0]!.paused = true;
    paused.sounds[0]!.on.ended();
    await settled();
    expect(paused.shown()).toBeNull();

    // Played again in the moment it stays, it stays.
    const again = desk();

    await again.desk.hear({ id: 9, chatId: 42, messageId: "550", at: NOW - 1_000, title: null, speech: false });
    again.sounds[0]!.paused = true;
    again.sounds[0]!.on.ended();
    again.sounds[0]!.paused = false;
    await settled();
    expect(again.shown()?.key).toBe("briefing:9");
  });

  test("leaves one heard long after it ended to its line", async () => {
    const held = desk();

    await held.desk.hear({ id: 11, chatId: 42, messageId: "552", at: NOW - 3_600_000, title: null, speech: false });
    expect(held.sounds.length).toBe(0);
    expect(held.shown()).toBeNull();
  });

  test("plays a briefing from its first sound and not again when it ends", async () => {
    const held = desk();
    const first = briefingOfEvent(sounding())!;
    const last = briefingOfEvent(ended({ soundAt: NOW - 500 }))!;

    await held.desk.hear(first);
    expect(held.sounds[0]?.played).toBe(1);

    await held.desk.hear(last);
    expect(held.sounds.length).toBe(1);
  });

  test("shows no position while the sound's length is not known, and one once it is", async () => {
    let shown: BriefingShown | null = null;
    const read = (): BriefingShown | null => shown;
    const sounds: GrowingSound[] = [];
    const held = new BriefingDesk(depsOf(read, (next) => (shown = next), (src, on) => {
      const sound = new GrowingSound(src, on);

      sounds.push(sound);
      return sound;
    }));

    await held.hear(briefingOfEvent(sounding())!);
    expect(sounds[0]?.played).toBe(1);
    expect(read()?.position()).toBeNull();

    sounds[0]!.known = true;
    expect(read()?.position()).toEqual({ at: 3, length: 9 });
  });

  test("ends a briefing that failed after its first sound, once the engine says so", async () => {
    const held = desk();

    await held.desk.hear(briefingOfEvent(sounding())!);
    held.sounds[0]!.on.failed();
    await settled();
    expect(held.shown()?.phase).toBe("paused");

    held.desk.ended(briefingEndOfEvent(ended({ state: "failed" }))!);
    expect(held.shown()).toBeNull();
  });

  test("plays one heard late by itself, and plays a briefing once", async () => {
    const held = desk();

    await held.desk.hear({ id: 8, chatId: 42, messageId: "549", at: NOW - 300_000, title: null, speech: false });
    expect(held.sounds[0]?.played).toBe(1);
    expect(held.shown()?.phase).toBe("playing");

    await held.desk.hear({ id: 8, chatId: 42, messageId: "549", at: NOW - 300_000, title: null, speech: false });
    expect(held.sounds.length).toBe(1);
  });

  test("ends the one playing and every one waiting on stop-listening", async () => {
    const held = desk();

    await held.desk.hear({ id: 9, chatId: 42, messageId: "550", at: NOW - 1_000, title: null, speech: false });
    await held.desk.hear({ id: 10, chatId: 42, messageId: "551", at: NOW - 1_000, title: null, speech: false });
    expect(held.desk.queued()).toEqual(["briefing:10"]);

    held.shown()?.stop();
    await Promise.resolve();
    expect(held.shown()).toBeNull();
    expect(held.desk.queued()).toEqual([]);
  });
});

// The few turns of the event loop a briefing ending and the next one starting take, with no clock waited on.
async function settled(): Promise<void> {
  for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
}

// A desk among tabs: the claims it posts are kept, and the moment the tabs have agreed is the test's to give.
function tabDesk(): { desk: Desk; sounds: StandInSound[]; claimed: string[]; agree: () => void } {
  let shown: BriefingShown | null = null;
  let agreed: () => void = () => undefined;
  const sounds: StandInSound[] = [];
  const claimed: string[] = [];
  const deps: DeskDeps = {
    ...depsOf(() => shown, (next) => (shown = next), (src, on) => {
      const sound = new StandInSound(src, on);

      sounds.push(sound);
      return sound;
    }),
    channel: () => ({ post: (word) => void (word.kind === "claim" && claimed.push(word.key)), close: () => undefined }),
    wait: () => new Promise<void>((resolve) => (agreed = resolve))
  };

  return { desk: new BriefingDesk(deps), sounds, claimed, agree: () => agreed() };
}

// A briefing of a room, ended a moment before the engine's stop or after it.
const of = (id: number, chatId: number, at = NOW - 1_000) => ({ id, chatId, messageId: "500" + id, at, title: null, speech: false });

describe("the engine's stop", () => {
  test("is read off the engine's event, for one room or for every room", () => {
    const stopped = (chatId: number | null): EngineEvent => ({ kind: "briefings.stopped", at: NOW, data: { chatId } });

    expect(briefingStopOfEvent(stopped(42))).toEqual({ chatId: 42, at: NOW });
    expect(briefingStopOfEvent(stopped(null))).toEqual({ chatId: null, at: NOW });
    expect(briefingStopOfEvent(ended())).toBeNull();
  });

  test("of a room ends its briefing playing and those of it waiting, and the other rooms' play on", async () => {
    const held = desk();

    await held.desk.hear(of(1, 42));
    await held.desk.hear(of(2, 42));
    await held.desk.hear(of(3, 43));
    expect(held.desk.queued()).toEqual(["briefing:2", "briefing:3"]);

    held.desk.silence({ chatId: 42, at: NOW });
    expect(held.sounds[0]?.paused).toBe(true);
    await settled();
    expect(held.desk.playing()).toBe("briefing:3");
    expect(held.sounds.map((one) => one.src)).toEqual(["/api/briefings/1/sound", "/api/briefings/3/sound"]);
  });

  test("of every room ends what plays and all that waits, and leaves the trial voice", async () => {
    const held = desk();

    await held.desk.hear(of(1, 42));
    held.desk.trial("/briefing-trial.ogg", "/rooms/1?settings=briefing");
    await held.desk.hear(of(2, 43));

    held.desk.silence({ chatId: null, at: NOW });
    await settled();
    expect(held.desk.playing()).toBe(BRIEFING_TRIAL_KEY);
    expect(held.desk.queued()).toEqual([]);

    held.desk.silence({ chatId: null, at: NOW });
    expect(held.desk.playing()).toBe(BRIEFING_TRIAL_KEY);
  });

  test("heard late leaves what ended after it playing and waiting, and ends what waits from before it", async () => {
    const held = desk();

    await held.desk.hear(of(1, 42, NOW - 100));
    await held.desk.hear(of(2, 42, NOW - 1_000));
    await held.desk.hear(of(3, 42, NOW - 50));

    held.desk.silence({ chatId: 42, at: NOW - 500 });
    held.desk.silence({ chatId: null, at: NOW - 500 });

    expect(held.desk.playing()).toBe("briefing:1");
    expect(held.sounds[0]?.paused).toBe(false);
    expect(held.desk.queued()).toEqual(["briefing:3"]);
  });

  test("leaves a paused briefing, or one waiting for a press, no more standing", async () => {
    const refused = refusingDesk();

    await refused.desk.hear(of(1, 42));
    expect(refused.shown()?.phase).toBe("blocked");

    refused.desk.silence({ chatId: null, at: NOW });
    expect(refused.shown()).toBeNull();
  });

  test("of another room reaches nothing", async () => {
    const held = desk();

    await held.desk.hear(of(1, 42));
    held.desk.silence({ chatId: 43, at: NOW });
    expect(held.desk.playing()).toBe("briefing:1");
    expect(held.sounds[0]?.paused).toBe(false);
  });

  test("keeps a briefing that ended at or before it from ever playing, as the switch comes back on, and plays one that ended after it", async () => {
    const held = tabDesk();

    held.desk.silence({ chatId: null, at: NOW - 500 });
    held.desk.silence({ chatId: 43, at: NOW });

    // A stopped briefing is not even a matter for the tabs to agree on: nothing is claimed as it is heard.
    const stopped = [held.desk.hear(of(1, 42, NOW - 1_000)), held.desk.hear(of(2, 42, NOW - 500)), held.desk.hear(of(3, 43, NOW))];

    expect(held.claimed).toEqual([]);
    await Promise.all(stopped);
    expect(held.desk.playing()).toBeNull();

    const later = held.desk.hear(of(4, 42, NOW - 100));

    held.agree();
    await later;
    expect(held.desk.playing()).toBe("briefing:4");
    expect(held.sounds).toHaveLength(1);
  });

  test.each([["every room", null], ["the room", 42]])("of %s stands though an older one is heard after it", async (_, chatId) => {
    const held = desk();

    held.desk.silence({ chatId, at: NOW - 100 });
    held.desk.silence({ chatId, at: NOW - 1_000 });
    await held.desk.hear(of(1, 42, NOW - 500));
    expect(held.desk.playing()).toBeNull();

    await held.desk.hear(of(2, 42, NOW - 50));
    expect(held.desk.playing()).toBe("briefing:2");
  });

  test("reaches a briefing the tabs are still agreeing on", async () => {
    const held = tabDesk();
    const hearing = held.desk.hear(of(1, 42));

    held.desk.silence({ chatId: 42, at: NOW });
    held.agree();
    await hearing;
    expect(held.claimed).toEqual(["briefing:1"]);
    expect(held.desk.playing()).toBeNull();
    expect(held.sounds).toHaveLength(0);
  });
});

// A desk of an account whose live talk may be held: what each line sounds is written down as it is told.
function talkLineDesk(over: Partial<DeskDeps> = {}, sound: (src: string, on: SoundHandlers) => StandInSound = (src, on) => new StandInSound(src, on)) {
  let shown: BriefingShown | null = null;
  const sounds: StandInSound[] = [];
  const told: string[] = [];
  const deps: DeskDeps = {
    ...depsOf(
      () => shown,
      (next) => (shown = next),
      (src, on) => {
        const made = sound(src, on);

        sounds.push(made);
        return made;
      }
    ),
    talkHeld: async () => true,
    sounds: (chatId, briefingId, phase) => void told.push(`${chatId}/${briefingId} ${phase}`),
    ...over
  };

  return { desk: new BriefingDesk(deps), shown: () => shown, sounds, told };
}

const line = (id: number) => ({ id, chatId: 42, messageId: null, at: NOW - 1_000, title: null, speech: true });

describe("a live talk's line", () => {
  test("sounds with no player, told as it plays, stands paused and ends, each once", async () => {
    let muted = false;
    const held = talkLineDesk({ muted: () => muted });

    await held.desk.hear(line(7));
    expect(held.sounds[0]?.played).toBe(1);
    expect(held.shown()).toBeNull();

    muted = true;
    held.desk.followMute();
    held.desk.followMute();
    muted = false;
    held.desk.followMute();
    held.sounds[0]!.on.ended();

    expect(held.told).toEqual(["42/7 playing", "42/7 paused", "42/7 playing", "42/7 ended"]);
    expect(held.desk.playing()).toBeNull();
  });

  test("tells nothing from a device that muted the briefings", async () => {
    const held = talkLineDesk({ muted: () => true });

    await held.desk.hear(line(7));
    held.sounds[0]!.on.ended();

    expect(held.sounds[0]?.played).toBe(1);
    expect(held.told).toEqual([]);
  });

  test("is a briefing with its player where the account holds no talk", async () => {
    const held = talkLineDesk({ talkHeld: async () => false });

    await held.desk.hear(line(7));

    expect(held.shown()?.key).toBe("briefing:7");
    expect(held.told).toEqual([]);
  });

  test("is left to the tab that talks, and does not play once the talk is over", async () => {
    let talking = true;
    const held = talkLineDesk({ talking: () => talking });

    await held.desk.hear(line(7));
    talking = false;
    await held.desk.hear(line(7));

    expect(held.sounds).toEqual([]);
  });

  test("goes where the browser refuses it, and the next one plays", async () => {
    let made = 0;
    const held = talkLineDesk({}, (src, on) => new (made++ === 0 ? RefusingSound : StandInSound)(src, on));

    await Promise.all([held.desk.hear(line(7)), held.desk.hear(line(8))]);
    await settled();

    expect(held.sounds[1]?.played).toBe(1);
    expect(held.told).toEqual(["42/8 playing"]);
  });

  test("paused by another player waits out the page's sound, and goes where the page plays none", async () => {
    let page = false;
    const held = talkLineDesk({ pagePlaying: () => page });

    await held.desk.hear(line(7));
    page = true;
    held.sounds[0]!.pause();
    page = false;
    held.desk.resume();
    held.sounds[0]!.pause();

    expect(held.told).toEqual(["42/7 playing", "42/7 paused", "42/7 playing", "42/7 paused", "42/7 ended"]);
    expect(held.desk.playing()).toBeNull();
  });

  test("keeps the order told where a later answer comes first", async () => {
    const answers: ((on: boolean) => void)[] = [];
    const held = talkLineDesk({ talkHeld: () => new Promise((resolve) => answers.push(resolve)) });
    const hearing = [held.desk.hear(line(7)), held.desk.hear(line(8))];

    await settled();
    answers[1]!(true);
    await settled();
    answers[0]!(true);
    await Promise.all(hearing);

    expect(held.desk.playing()).toBe("briefing:7");
    expect(held.desk.queued()).toEqual(["briefing:8"]);
  });

  test("never plays where the room's briefings were stopped while the answer was awaited", async () => {
    let answer: (on: boolean) => void = () => undefined;
    const held = talkLineDesk({ talkHeld: () => new Promise((resolve) => (answer = resolve)) });
    const hearing = held.desk.hear(line(7));

    await settled();
    held.desk.silence({ chatId: 42, at: NOW });
    answer(true);
    await hearing;

    expect(held.sounds).toEqual([]);
  });
});
