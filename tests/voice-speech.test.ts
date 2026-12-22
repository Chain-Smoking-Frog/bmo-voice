// A build the node scripts run apart on a node (docs/voice-plan.md, 「The speech server」): the lines run here by bash
// against a node's home made in a temporary folder.

import { afterEach, beforeEach, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { awaitBuild, startBuild } from "../scripts/lib/node-shell";
import { voicePushStamp } from "../scripts/lib/voice-node";

import type { NodeShell } from "../scripts/lib/node-shell";

let scratch: string;
let home: string;
let shell: NodeShell;

function nodeAt(at: string): NodeShell {
  return {
    async run(command, input) {
      const ran = Bun.spawnSync(["bash", "-c", command], { env: { ...process.env, HOME: at }, stdin: Buffer.from(input ?? "") });

      return { code: ran.exitCode, stdout: ran.stdout.toString(), stderr: ran.stderr.toString() };
    },
    async put(path, bytes) {
      writeFileSync(path, bytes);
    },
    async get(path) {
      return readFileSync(path);
    },
  };
}

beforeEach(() => {
  scratch = mkdtempSync(join(tmpdir(), "voice-speech-"));
  home = join(scratch, "home");
  mkdirSync(home);
  shell = nodeAt(home);
});

afterEach(() => {
  rmSync(scratch, { recursive: true, force: true });
});

test("the push stamp counts each of the server's files and the environment", () => {
  const bytes = (text: string): Uint8Array => new TextEncoder().encode(text);
  const push = { server: bytes("server"), turn: bytes("turn"), level: bytes("level"), intonation: bytes("intonation"), reading: [bytes("reading")], unit: "unit", environment: "environment", token: "token", voices: [] };

  expect(voicePushStamp(push)).toBe(voicePushStamp({ ...push }));
  expect(voicePushStamp(push)).not.toBe(voicePushStamp({ ...push, turn: bytes("another turn") }));
  expect(voicePushStamp(push)).not.toBe(voicePushStamp({ ...push, level: bytes("another level") }));
  expect(voicePushStamp(push)).not.toBe(voicePushStamp({ ...push, reading: [bytes("another reading")] }));
  expect(voicePushStamp(push)).not.toBe(voicePushStamp({ ...push, intonation: bytes("another intonation") }));
  expect(voicePushStamp(push)).not.toBe(voicePushStamp({ ...push, server: bytes("another server") }));
  expect(voicePushStamp(push)).not.toBe(voicePushStamp({ ...push, environment: "another environment" }));
});

test("a build run apart is waited for to its exit, and a failed one refuses the node", async () => {
  await startBuild(shell, "place", "build", "false");
  await expect(awaitBuild(shell, "place", "build")).rejects.toThrow("building ended with 1");

  await startBuild(shell, "place", "build", `echo "it's built" > made`);
  await awaitBuild(shell, "place", "build");
  expect(readFileSync(join(home, "place/made"), "utf8")).toBe("it's built\n");
});
