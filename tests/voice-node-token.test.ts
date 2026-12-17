// The token every voice node is asked with (docs/voice-plan.md, 「The speech server」): made once in the form a
// secret-shape sweep finds by its prefix, and read back in that form or the bare one made before it.

import { afterAll, describe, expect, test } from "bun:test";
import { randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { keptNodeToken } from "../scripts/lib/voice-node";
import { readTokenFile } from "../scripts/lib/settings";

const scratch = mkdtempSync(join(tmpdir(), "voice-node-token-"));

afterAll(() => rmSync(scratch, { recursive: true, force: true }));

function kept(name: string, text: string, mode = 0o600): string {
  const path = join(scratch, name);

  writeFileSync(path, text, { mode });

  return path;
}

describe("the voice nodes' token", () => {
  test("made where none stands opens with the prefix and is kept readable by its owner alone", () => {
    const path = join(scratch, "made", "voice.token");
    const made = keptNodeToken(path);

    expect(made).toEqual({ token: expect.stringMatching(/^sk-bmo-[0-9a-f]{64}$/), made: true });

    const token = (made as { token: string }).token;

    expect(token).toMatch(/^sk-[A-Za-z0-9_-]{20,}$/);
    expect(readFileSync(path, "utf8")).toBe(`${token}\n`);
    expect(statSync(path).mode & 0o777).toBe(0o600);
    expect(keptNodeToken(path)).toEqual({ token, made: false });
  });

  test("kept as the bare hex made before the prefix is still read", () => {
    const bare = randomBytes(32).toString("hex");
    const path = kept("bare.token", `${bare}\n`);

    expect(readTokenFile(path)).toBe(bare);
    expect(keptNodeToken(path)).toEqual({ token: bare, made: false });
  });

  test("kept where others may read it is refused and left as it stands", () => {
    const path = kept("open.token", "tester\n", 0o644);

    expect(keptNodeToken(path)).toBe(`${path} is there but not a usable token file (it must be 0600 and not empty)`);
    expect(readFileSync(path, "utf8")).toBe("tester\n");
  });
});
