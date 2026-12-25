import { GlobalRegistrator } from "@happy-dom/global-registrator";
import { afterAll, beforeAll, describe, expect, test } from "bun:test";

import { elementSound } from "../app/domain/briefing";

beforeAll(() => GlobalRegistrator.register());
afterAll(() => GlobalRegistrator.unregister());

const unheard = { playing: () => undefined, paused: () => undefined, waits: () => undefined, gaveWay: () => undefined, ended: () => undefined, failed: () => undefined };

// The page's element with its place and its length in the test's hand; loading it forgets its place, as a browser does.
function soundAt(place: number, length: number) {
  const seen = { at: place, loads: 0 };
  // What the page told of it, and what the browser says of it.
  const told = { thaws: 0 };
  const says: { paused: boolean; ended: boolean; error: object | null } = { paused: true, ended: false, error: null };
  const sound = elementSound("/sound", { ...unheard, thawed: () => (told.thaws += 1) });
  const element = document.body.querySelector<HTMLAudioElement>("audio:last-of-type")!;

  Object.defineProperties(element, {
    currentTime: { get: () => seen.at, set: (to: number) => (seen.at = to) },
    duration: { get: () => length },
    paused: { get: () => says.paused },
    ended: { get: () => says.ended },
    error: { get: () => says.error },
    play: { value: async () => void (says.paused = false) },
    load: {
      value: () => {
        seen.at = 0;
        seen.loads += 1;
        says.error = null;
        says.paused = true;
      }
    }
  });

  return { sound, seen, told, says };
}

const thaw = () => document.dispatchEvent(new Event("resume"));
const comeBack = (persisted: boolean) => window.dispatchEvent(Object.assign(new Event("pageshow"), { persisted }));

describe("a briefing's sound in a page the browser froze", () => {
  test.each([
    ["thaws", thaw],
    ["comes back by the back button", () => comeBack(true)]
  ])("is loaded again at its place where its length was not known, once the page %s", (_, back) => {
    const { sound, seen } = soundAt(3.99, Infinity);

    back();

    expect(seen).toEqual({ at: 3.99, loads: 1 });
    sound.release();
  });

  test.each([
    ["its length is known", 3.99, 27, thaw],
    ["it had not begun", 0, Infinity, thaw],
    ["the page is only shown for the first time", 3.99, Infinity, () => comeBack(false)]
  ])("is left alone where %s", (_, place, length, back) => {
    const { sound, seen } = soundAt(place, length);

    back();

    expect(seen).toEqual({ at: place, loads: 0 });
    sound.release();
  });

  test.each([
    ["its length was not known, as loading it again pauses it", 3.99, Infinity, { paused: false }, 1],
    ["the browser left it paused", 3.99, 27, { paused: true }, 1],
    ["it plays on by itself", 3.99, 27, { paused: false }, 0],
    ["it had not begun", 0, Infinity, { paused: true }, 0],
    ["it had ended", 27, Infinity, { paused: true, ended: true }, 0]
  ])("is told to stand still or not where %s", (_, place, length, state, thaws) => {
    const { sound, told, says } = soundAt(place, length);

    Object.assign(says, state);
    thaw();

    expect(told.thaws).toBe(thaws);
    sound.release();
  });

  test("is loaded again at its place by a press after that failed, within the press, and only then", () => {
    const { sound, seen, says } = soundAt(3.99, Infinity);

    thaw();
    seen.at = 0;
    says.error = {};
    void sound.play();
    expect(seen).toEqual({ at: 3.99, loads: 2 });
    expect(says.paused).toBe(false);

    void sound.play();
    expect(seen.loads).toBe(2);
    sound.release();
  });

  test("is not loaded again once it was let go", () => {
    const { sound, seen } = soundAt(3.99, Infinity);

    sound.release();
    const { loads } = seen;
    thaw();

    expect(seen.loads).toBe(loads);
  });
});
