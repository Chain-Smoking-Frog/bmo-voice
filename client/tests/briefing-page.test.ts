import { GlobalRegistrator } from "@happy-dom/global-registrator";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, test } from "bun:test";
import { createApp, effectScope, inject, onScopeDispose, ref, watch } from "vue";

import { useBriefings } from "../app/domain/briefing";

import type { EffectScope, Ref } from "vue";
import type { BriefingShown } from "../app/domain/briefing";

// The player as a console's page holds it (docs/briefing-player.md, 「The player taken off its page」): the page's shared
// state and its people stay while the player is taken off and put back. Vue is real; what the page and the browser give
// the player stands in here, its waits in the test's hand.

const STAND_INS = ["useState", "inject", "watch", "onScopeDispose", "useAppConfig", "useRuntimeConfig", "$fetch", "EventSource", "BroadcastChannel", "setTimeout", "setInterval"] as const;

class Stream {
  static open: Stream[] = [];
  private readonly listeners = new Map<string, (message: { data: string; lastEventId: string }) => void>();

  constructor() {
    Stream.open.push(this);
  }

  addEventListener(kind: string, listener: (message: { data: string; lastEventId: string }) => void): void {
    this.listeners.set(kind, listener);
  }

  close(): void {
    Stream.open = Stream.open.filter((one) => one !== this);
  }

  say(kind: string, data: object): void {
    this.listeners.get(kind)?.({ data: JSON.stringify({ id: 1, kind, at: Date.now(), data }), lastEventId: "1" });
  }
}

let kept: Map<string, PropertyDescriptor | undefined>;
let state = new Map<string, Ref<unknown>>();
let waiting: (() => void)[] = [];
let signedIn: string | null = "7";
let players: EffectScope[] = [];

beforeAll(() => {
  GlobalRegistrator.register();
  kept = new Map(STAND_INS.map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)]));

  const standIns: Record<(typeof STAND_INS)[number], unknown> = {
    useState: (key: string, first: () => unknown) => {
      if (!state.has(key)) state.set(key, ref(first()));

      return state.get(key);
    },
    inject,
    watch,
    onScopeDispose,
    useAppConfig: () => ({ bmoUi: { relayBase: "/api" } }),
    useRuntimeConfig: () => ({ app: { baseURL: "/" } }),
    $fetch: async () => ({ on: false }),
    EventSource: Stream,
    BroadcastChannel: undefined,
    setTimeout: (run: () => void) => waiting.push(run),
    setInterval: () => 0
  };

  for (const name of STAND_INS) Object.defineProperty(globalThis, name, { value: standIns[name], configurable: true, writable: true });
});

afterAll(async () => {
  for (const [name, was] of kept) {
    if (was === undefined) Reflect.deleteProperty(globalThis, name);
    else Object.defineProperty(globalThis, name, was);
  }
  await GlobalRegistrator.unregister();
});

beforeEach(() => {
  state = new Map();
  waiting = [];
  signedIn = "7";
  players = [];
  localStorage.clear();
});

afterEach(() => {
  for (const player of players) player.stop();
});

async function settled(): Promise<void> {
  for (let turn = 0; turn < 60; turn += 1) await Promise.resolve();
}

// Ends every wait begun so far, and those they begin, a few times over.
async function pass(): Promise<void> {
  for (let times = 0; times < 4; times += 1) {
    await settled();
    for (const run of waiting.splice(0)) run();
  }
  await settled();
}

// The console puts the player on its page.
function putOn(): EffectScope {
  const player = effectScope();
  const app = createApp({});

  app.provide("bmo-console-people", { me: async () => (signedIn === null ? null : { user: signedIn }) });
  app.runWithContext(() => player.run(() => useBriefings((key: string) => key)));
  players.push(player);

  return player;
}

function tell(id: number, kind = "briefing.ended", over: object = {}): void {
  const now = Date.now();

  for (const stream of Stream.open) {
    stream.say(kind, { id, chatId: 1, messageId: null, kind: "summary", title: null, state: "done", plays: true, synthesisId: id, soundAt: now, finishedAt: now, ...over });
  }
}

const shown = (): string | undefined => (state.get("bmo-briefing")?.value as BriefingShown | null)?.key;
const sounds = (): HTMLAudioElement[] => [...document.querySelectorAll<HTMLAudioElement>("audio[data-briefing]")];

// A player that plays briefing 1 with briefing 2 waiting behind it.
async function playing(): Promise<EffectScope> {
  const player = putOn();

  tell(1);
  await pass();
  tell(2);
  await pass();
  expect(shown()).toBe("briefing:1");
  expect(state.get("bmo-briefing-queue")?.value).toEqual(["briefing:2"]);

  return player;
}

describe("the player of a console's page", () => {
  test("ends what it plays and its stream as it is taken off", async () => {
    const player = await playing();

    player.stop();
    await settled();

    expect([shown(), sounds().length, Stream.open.length]).toEqual([undefined, 0, 0]);
  });

  test.each([
    ["at once", async () => undefined],
    ["a while later", settled]
  ])("goes on with what waited where it is put back %s", async (_, between) => {
    const player = await playing();

    player.stop();
    await between();
    putOn();
    await pass();

    expect(shown()).toBe("briefing:2");
    expect(sounds()).toHaveLength(1);
  });

  test.each([["another", "8"], ["nobody", null]])("goes on with nothing where %s is signed in by then", async (_, reader) => {
    const player = await playing();

    player.stop();
    await settled();
    signedIn = reader;
    putOn();
    await pass();

    expect(shown()).toBeUndefined();
  });

  test("plays a briefing cut off after its first sound once the engine tells its end", async () => {
    putOn();
    tell(1, "briefing.sounding", { state: "speaking", finishedAt: null });
    await pass();
    sounds()[0]!.dispatchEvent(new Event("error"));
    await settled();
    expect((state.get("bmo-briefing")?.value as BriefingShown).phase).toBe("paused");

    tell(1);
    await settled();
    expect((state.get("bmo-briefing")?.value as BriefingShown).phase).toBe("playing");
  });
});
