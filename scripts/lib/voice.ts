import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

import { releaseRoot } from "./settings";

// What the scripts share with the service about a voice (docs/voice-plan.md): the engines a served voice may belong
// to, what a voice folder declares and the emotions a line may carry.

// The voice's own policy values (`policy/voice.toml`).
const policy = Bun.TOML.parse(readFileSync(join(releaseRoot, "policy/voice.toml"), "utf8")) as {
  emotions: string[];
  engines: string[];
  token_prefix: string;
};

// What every token the voice makes as a credential opens with (`policy/voice.toml`).
export const tokenPrefix = policy.token_prefix;

// The engines a served voice may belong to (`policy/voice.toml`, docs/voice-plan.md 「The synthesiser」).
export const servedEngines: readonly string[] = policy.engines;

// The fields its `voice.toml`'s `[speech]` table must name that a folder's does not.
export function speechUnnamed(folder: string): string[] {
  const { speech } = Bun.TOML.parse(readFileSync(join(folder, "voice.toml"), "utf8")) as { speech?: Record<string, unknown> };

  return ["address", "model", "voice"].filter((field) => typeof speech?.[field] !== "string" || speech[field] === "");
}

// The engine a voice folder's `voice.toml` names; `voxcpm2` for a folder that holds none, which is what VoxCPM2's
// folders are (docs/voice-plan.md, 「The voices」).
export function voiceEngine(folder: string): string {
  const declaration = join(folder, "voice.toml");

  if (!existsSync(declaration)) {
    return "voxcpm2";
  }

  return String((Bun.TOML.parse(readFileSync(declaration, "utf8")) as { engine?: unknown }).engine ?? "");
}

// The emotions a voice may be spoken with.
export const voiceEmotions: readonly string[] = policy.emotions;
