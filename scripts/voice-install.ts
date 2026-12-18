// The voices, brought where a synthesis may rely on them and written into the table that says which one speaks
// (docs/voice-plan.md, 「The voices」).
//
// `--add <name> --checkpoint <dir>` brings one voice in under a name of its own, by its folder's `voice.toml` alone:
// a speech API's voice, kept in the runtime data root, outside every checkout and taken by the deploy's own backup.
// A folder whose `voice.toml` names an engine the policy does not is refused, and so is one whose `[speech]` table
// names no `address`, `model` or `voice`. The first voice on an empty table is the current one; any later one is not,
// so it can be heard by name and then chosen with `--use`. Running it again for a name the table holds is refused,
// and a file already in place is left alone.
//
// The current voice speaks wherever nothing names another; `--use <name>` moves the mark and copies nothing, and a
// retired voice is refused. An agent whose registration names a voice of its own speaks in that one, which is the
// registration's to change. `--prompt` and `--prompt-en` are refused: no served voice takes a continuation prompt.
//
//   bun scripts/voice-install.ts
//   bun scripts/voice-install.ts --add <name> --checkpoint <dir> [--dry-run]
//   bun scripts/voice-install.ts --use <name>

import { copyFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import { basename, dirname, join } from "node:path";

import { voicesFolder } from "./lib/settings";
import { nowSeconds, store } from "./lib/store";
import { servedEngines, speechUnnamed, voiceEngine } from "./lib/voice";

const args = process.argv.slice(2);
const argValue = (name: string): string | null => {
  const at = args.indexOf(name);

  return at === -1 || at + 1 >= args.length ? null : (args[at + 1] as string);
};
const dryRun = args.includes("--dry-run");
const use = argValue("--use");
const added = argValue("--add");
const promptOf = argValue("--prompt");
const promptEnOf = argValue("--prompt-en");

async function list(): Promise<void> {
  for (const row of await store().voices()) {
    const engine = voiceEngine(row.checkpoint);
    const served = servedEngines.includes(engine) ? engine : `${engine}, retired and never spoken`;

    console.log(`voice-install: ${row.current ? ">" : " "} ${row.name} · ${served} · ${row.checkpoint}`);
  }
}

async function refuseUnknown(name: string): Promise<never> {
  console.error(`voice-install: there is no voice called ${name}. The table holds: ${(await store().voices()).map((row) => row.name).join(", ") || "nothing yet"}`);
  process.exit(1);
}

function refuse(why: string): never {
  console.error(`voice-install: ${why}`);
  process.exit(1);
}

if (promptOf !== null || promptEnOf !== null) {
  refuse("no served voice takes a continuation prompt (docs/voice-plan.md, 「The voices」)");
}

if (use !== null) {
  const row = (await store().voice(use)) ?? (await refuseUnknown(use));
  const engine = voiceEngine(row.checkpoint);

  if (!servedEngines.includes(engine)) {
    refuse(`${use} is a ${engine} voice, an engine the voice no longer speaks; it is kept and never made current`);
  }

  await store().setCurrentVoice(use, nowSeconds());

  // The voice an agent speaks in is its registration's where that names one (docs/voice-plan.md, 「The voices」, 「Whose
  // voice」); agency states no route to write it, so that stays the registration's to change.
  console.log(`voice-install: ${use} is the current voice; an agent whose registration names a voice of its own still speaks in that one`);
  await list();
  process.exit(0);
}

function bring(from: string, to: string): void {
  if (existsSync(to)) {
    console.log(`voice-install: already here, left alone: ${to}`);

    return;
  }

  if (!existsSync(from)) {
    refuse(`nothing to copy from ${from}`);
  }

  if (dryRun) {
    console.log(`voice-install: would copy ${from} -> ${to} (${statSync(from).size} bytes)`);

    return;
  }

  mkdirSync(dirname(to), { recursive: true });
  copyFileSync(from, to);
  console.log(`voice-install: copied ${basename(from)} -> ${to} (${statSync(to).size} bytes)`);
}

// A name is a directory under the voices folder beside `reference/`, so it is one plain word and never that one.
if (added !== null) {
  const from = argValue("--checkpoint") ?? "";

  if (!/^[a-z0-9][a-z0-9-]*$/.test(added) || added === "reference") {
    refuse(`a voice's name is lower-case letters, digits and hyphens, and not "reference": ${added}`);
  }

  if (from === "") {
    refuse("--add <name> --checkpoint <dir>: the folder the voice.toml comes from");
  }

  if (!existsSync(join(from, "voice.toml"))) {
    refuse(`${from} does not hold voice.toml`);
  }

  const engine = voiceEngine(from);

  if (!servedEngines.includes(engine)) {
    refuse(`${from} is a ${engine} voice, and the voice speaks ${servedEngines.join(" and ")} voices only`);
  }

  const unnamed = speechUnnamed(from);

  if (unnamed.length > 0) {
    refuse(`${from}'s voice.toml names no ${unnamed.join(", ")} under [speech]`);
  }

  if (await store().voice(added) !== null) {
    refuse(`the table already holds a voice called ${added}`);
  }

  const checkpoint = join(voicesFolder(), added);

  bring(join(from, "voice.toml"), join(checkpoint, "voice.toml"));

  const current = (await store().currentVoice()) === null;

  if (dryRun) {
    console.log(`voice-install: would add ${added}${current ? " as the current voice" : ""}`);
    process.exit(0);
  }

  // A speech API's voice takes no clip, guidance, steps or delivery, so those columns stand empty.
  await store().seedVoice({ name: added, checkpoint, reference: "", cfg: 0, steps: 0, style: "", seed: 0, prompts: {}, bySentence: true, current }, nowSeconds());
}

await list();
process.exit(0);
