// What the node scripts put on a node (docs/voice-plan.md, 「The speech server」): the lines run here by bash against
// a node's home made in a temporary folder.

import { afterEach, beforeEach, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

import { awaitBuild, carryFile, NodeRefused, startBuild } from "../scripts/lib/node-shell";
import { speechVoiceLaying } from "../scripts/lib/voice-node";

import type { NodeShell } from "../scripts/lib/node-shell";

let scratch: string;
let home: string;
let shell: NodeShell;

function write(root: string, files: Record<string, string>): void {
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  }
}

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

test("an uploaded voice takes the place of the one of its name whole, and no other voice is touched", async () => {
  const voices = join(home, "place/speech-voices");

  write(voices, {
    "a voice/model.pth": "old weights",
    "a voice/stale": "old",
    "other/model.pth": "other weights",
    ".incoming-a voice/model.pth": "new weights",
  });

  expect((await shell.run(speechVoiceLaying("place/speech-voices", "a voice"))).code).toBe(0);
  expect(readdirSync(voices).sort()).toEqual(["a voice", "other"]);
  expect(readdirSync(join(voices, "a voice"))).toEqual(["model.pth"]);
  expect(readFileSync(join(voices, "a voice/model.pth"), "utf8")).toBe("new weights");
});

test("a carried file takes its name only where its digest is the one it left with", async () => {
  const source = join(scratch, "model.pth");
  const folder = join(home, "a folder");
  writeFileSync(source, "weights");

  await carryFile(shell, source, folder, "model.pth", createHash("sha256").update("weights").digest("hex"));
  expect(readFileSync(join(folder, "model.pth"), "utf8")).toBe("weights");

  await expect(carryFile(shell, source, folder, "other.pth", "0".repeat(64))).rejects.toThrow(NodeRefused);
  expect(existsSync(join(folder, "other.pth"))).toBe(false);
  expect(readdirSync(join(folder, ".incoming"))).toEqual([]);
});

test("a build run apart is waited for to its exit, and a failed one refuses the node", async () => {
  await startBuild(shell, "place", "build", "false");
  await expect(awaitBuild(shell, "place", "build")).rejects.toThrow("building ended with 1");

  await startBuild(shell, "place", "build", `echo "it's built" > made`);
  await awaitBuild(shell, "place", "build");
  expect(readFileSync(join(home, "place/made"), "utf8")).toBe("it's built\n");
});
