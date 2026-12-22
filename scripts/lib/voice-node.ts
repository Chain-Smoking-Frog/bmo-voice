import { createHash, randomBytes } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";

import { nodeTarget, reservedAgainst } from "./node";
import { nodeShell, shellWord } from "./node-shell";
import { nodePlace, readTokenFile } from "./settings";
import { store } from "./store";
import { tokenPrefix } from "./voice";

import type { NodeShell } from "./node-shell";

// The scripts' way to the voice nodes, those that lend their cards to the speech server (docs/voice-plan.md, 「The
// speech server」). Which nodes there are is the voice node list, read at every call; how each is reached is the node
// service's answer for it.

// The voice's own name, the one a node's role may reserve the node for and its server declares to the node's card
// arbiter.
export const VOICE_SERVICE = "voice";

// Where everything lands on the node, relative to its home (`weights/checkpoints.toml`).
export const VOICE_PLACE = nodePlace;

// The token every voice node is asked with, kept at `path`: read where a usable token file stands, made once where
// none does, the policy's prefix and 32 random bytes as hex, `0600`. A token made before without the prefix is read
// as it stands. A file that stands but is not usable is said, never written over.
export function keptNodeToken(path: string): { token: string; made: boolean } | string {
  const kept = readTokenFile(path);

  if (kept !== null) {
    return { token: kept, made: false };
  }

  if (existsSync(path)) {
    return `${path} is there but not a usable token file (it must be 0600 and not empty)`;
  }

  const made = tokenPrefix + randomBytes(32).toString("hex");

  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, `${made}\n`, { mode: 0o600, flag: "wx" });

  return { token: made, made: true };
}

// One file of the voices directory as the stamp sees it: its place under the directory, its size and the
// millisecond it was last written. The weights are tens of megabytes, so they are told apart by these rather than
// read.
export interface VoiceFile {
  path: string;
  size: number;
  mtimeMs: number;
}

// What a push brings the node: the server's files, the unit, the token and the voices, with the digest of the
// environment the server runs on.
export interface VoicePush {
  server: Uint8Array;
  turn: Uint8Array;
  level: Uint8Array;
  intonation: Uint8Array;
  reading: readonly Uint8Array[];
  unit: string;
  environment: string;
  token: string;
  voices: readonly VoiceFile[];
}

// Every file under the voices directory a push packs; a directory that is not there is no files at all.
export function voicesManifest(root: string): VoiceFile[] {
  const found: VoiceFile[] = [];

  const walk = (dir: string): void => {
    let names: string[];

    try {
      names = readdirSync(dir);
    } catch {
      return;
    }

    for (const name of names) {
      const path = join(dir, name);
      const stat = lstatSync(path);

      if (stat.isDirectory()) {
        walk(path);
      } else if (stat.isFile()) {
        found.push({ path: relative(root, path), size: stat.size, mtimeMs: Math.floor(stat.mtimeMs) });
      }
    }
  };

  walk(root);

  return found;
}

// The voices directory as a push carries it: every file the manifest counts, as one tar.
export function voicesPack(root: string): Uint8Array {
  const packed = Bun.spawnSync(["tar", "-C", root, "-cf", "-", "."]);

  if (packed.exitCode !== 0) {
    throw new Error(`the voices directory could not be packed: ${packed.stderr.toString().trim()}`);
  }

  return packed.stdout;
}

// The node's line that makes the voices directory `folder` the pack's (docs/voice-plan.md, 「The speech server」):
// the pack a push left as `<folder>.tar` in the place under the account's home is unpacked into a folder apart, which
// then takes the directory's place whole, so whatever the pack does not carry is gone. Each step runs only once the
// one before it succeeded, so a pack that does not unpack leaves the directory as it stood, and what a push left
// halfway, the two folders of its own beside the directory, is cleared first.
export function voicesLaying(place: string, folder: string): string {
  const [standing, pack, incoming, previous] = [folder, `${folder}.tar`, `${folder}.incoming`, `${folder}.previous`].map(shellWord);

  return [
    `cd ~/${shellWord(place)}`,
    `rm -rf ${incoming} ${previous}`,
    `mkdir ${incoming}`,
    `tar -C ${incoming} -xf ${pack}`,
    `rm -f ${pack}`,
    `if [ -e ${standing} ]; then mv ${standing} ${previous}; fi`,
    `mv ${incoming} ${standing}`,
    `rm -rf ${previous}`,
  ].join(" && ");
}

// The stamp of one push, as the hex of a digest. The token goes in only as its own digest, so the stamp standing on
// the node says nothing about it beyond whether it moved.
export function voicePushStamp(push: VoicePush): string {
  const digest = (data: Uint8Array | string): string => createHash("sha256").update(data).digest("hex");

  return digest(JSON.stringify({
    server: digest(push.server),
    turn: digest(push.turn),
    level: digest(push.level),
    intonation: digest(push.intonation),
    reading: push.reading.map(digest),
    unit: push.unit,
    environment: push.environment,
    token: digest(push.token),
    voices: [...push.voices].sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0)),
  }));
}

// The voice node list, in its order.
export async function voiceNodeNames(): Promise<string[]> {
  return await store().voiceNodes();
}

function unreachable(why: string): Error {
  return new Error(`voice node unreachable: ${why}`);
}

const said = (error: unknown): string => (error instanceof Error ? error.message : String(error));

// The shell of a node by its name, whatever its role reserves it for: what is stopped there is the voice's. A name
// the node service does not list, or a node that cannot be reached as it stands, is the node out of reach.
export async function anyNodeShell(name: string): Promise<NodeShell> {
  try {
    return await nodeShell(name, await nodeTarget(name));
  } catch (error) {
    throw unreachable(`there is no reachable node called ${name}: ${said(error)}`);
  }
}

// The shell of a node the voice may speak on: one its role does not reserve for other services.
export async function voiceNodeShell(name: string): Promise<NodeShell> {
  let target;

  try {
    target = await nodeTarget(name);
  } catch (error) {
    throw unreachable(`there is no reachable node called ${name}: ${said(error)}`);
  }

  const reserved = reservedAgainst(target, VOICE_SERVICE);

  if (reserved !== null) {
    throw unreachable(reserved);
  }

  try {
    return await nodeShell(name, target);
  } catch (error) {
    throw unreachable(said(error));
  }
}
