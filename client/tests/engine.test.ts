import { afterAll, beforeEach, expect, mock, test } from "bun:test";

mock.module("bmo-ui/app/domain/relay", () => ({ relayAddress: (service: string, path: string) => `/api/${service}${path}` }));

class StandIn {
  static readonly CLOSED = 2;
  static made: StandIn[] = [];
  readyState = 1;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  private readonly listeners = new Map<string, (message: { data: string; lastEventId: string }) => void>();

  constructor(readonly url: string) {
    StandIn.made.push(this);
  }

  addEventListener(kind: string, listener: (message: { data: string; lastEventId: string }) => void): void {
    this.listeners.set(kind, listener);
  }

  close(): void {
    this.readyState = StandIn.CLOSED;
  }

  say(kind: string, id: string): void {
    this.listeners.get(kind)!({ data: JSON.stringify({ id: Number(id), kind, at: 1, data: {} }), lastEventId: id });
  }

  fail(): void {
    this.readyState = StandIn.CLOSED;
    this.onerror!();
  }
}

const real = { EventSource: globalThis.EventSource, setTimeout: globalThis.setTimeout, fetch: Reflect.get(globalThis, "$fetch") };
let waiting: (() => void)[] = [];
let answer = 503;
// What the page was asked for, as the engine reads it: from where, and whether as JSON rather than as the stream.
let asks: { after: string | null; json: boolean }[] = [];

Object.assign(globalThis, {
  EventSource: StandIn,
  setTimeout: (run: () => void) => waiting.push(run),
  $fetch: async (address: string, options?: { headers?: Record<string, string> }) => {
    asks.push({ after: new URL(address, "http://console").searchParams.get("after"), json: options?.headers?.accept === "application/json" });
    throw Object.assign(new Error("refused"), { statusCode: answer });
  }
});

afterAll(() => {
  Object.assign(globalThis, { EventSource: real.EventSource, setTimeout: real.setTimeout, $fetch: real.fetch });
});

const { followEngine } = await import("../app/domain/engine");

async function settled(): Promise<void> {
  for (let turn = 0; turn < 10; turn++) await Promise.resolve();
}

beforeEach(() => {
  StandIn.made = [];
  waiting = [];
  answer = 503;
  asks = [];
});

test("a stream lost while the engine restarts is opened again after the last event read", async () => {
  followEngine(() => {});
  StandIn.made[0]!.say("briefing.ended", "41");
  StandIn.made[0]!.fail();
  await settled();
  waiting.shift()!();

  expect(StandIn.made.map((one) => one.url.includes("after=41"))).toEqual([false, true]);
});

test("a reader the stream is refused to is not asked again", async () => {
  for (const status of [401, 403, 404]) {
    followEngine(() => {});
    answer = status;
    StandIn.made.at(-1)!.fail();
    await settled();
  }

  expect(waiting).toEqual([]);
});

test("a stream whose place the engine no longer keeps is opened again from what is new", async () => {
  followEngine(() => {});
  StandIn.made[0]!.say("briefing.ended", "41");
  answer = 410;
  StandIn.made[0]!.fail();
  await settled();
  waiting.shift()!();

  expect(asks).toEqual([{ after: "41", json: true }]);
  expect(StandIn.made.map((one) => one.url.includes("after="))).toEqual([false, false]);
});
