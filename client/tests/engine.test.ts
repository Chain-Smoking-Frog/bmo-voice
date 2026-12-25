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

Object.assign(globalThis, {
  EventSource: StandIn,
  setTimeout: (run: () => void) => waiting.push(run),
  $fetch: async () => {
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
