// The speech server's environment on a voice node, as `synth/speech.toml` pins it: the steps a setup runs there, the
// digests a node is told apart by, and the reader's weights carried to it.

import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

import { carryFile, digestOf, mustRun, NodeRefused, nodeHome, shellWord } from "./node-shell";
import { releaseRoot } from "./settings";
import { VOICE_PLACE } from "./voice-node";

import type { NodeShell } from "./node-shell";

export interface WeightFile {
  name: string;
  bytes: number;
  sha256: string;
}

interface Environment {
  applio: { repository: string; commit: string; requirements: string; torch_index: string; python: string };
  supertonic: { version: string; onnxruntime_gpu: string; revision: string };
  pyloudnorm: { version: string };
  hearing: { model: string; revision: string };
  reader: {
    repository: string;
    commit: string;
    extra: string;
    python: string;
    leave_out: string[];
    torchao: string;
    weights: { repository: string; revision: string; file: WeightFile[] };
  };
}

export const environment = Bun.TOML.parse(readFileSync(join(releaseRoot, "synth/speech.toml"), "utf8")) as Environment;

// Where the environment stands under the account's home on the node.
export const applioPlace = `${VOICE_PLACE}/applio`;
export const supertonicPlace = `${VOICE_PLACE}/supertonic`;
export const hearingPlace = `${VOICE_PLACE}/hearing`;
export const readerPlace = `${VOICE_PLACE}/fish-speech`;
export const weightsPlace = `${VOICE_PLACE}/s2-pro`;

// The machine's own certificate store. A node may stand behind a proxy that signs what it passes with a certificate
// only that store trusts, so the downloads are made to trust it rather than the bundles uv and Python carry.
const systemCerts = "/etc/ssl/certs/ca-certificates.crt";
const certExports = `export UV_SYSTEM_CERTS=1 SSL_CERT_FILE=${systemCerts} REQUESTS_CA_BUNDLE=${systemCerts}`;
// The largest wheels take minutes on a slow link, past uv's 30 s and 3 retries.
const patience = "export UV_HTTP_TIMEOUT=600 UV_HTTP_RETRIES=8";
// uv into the account where it is missing, nothing written to the account's shell profile.
const uvStep = "{ test -x ~/.local/bin/uv || curl -LsSf https://astral.sh/uv/install.sh | env UV_NO_MODIFY_PATH=1 sh; }";

// The line that leaves the checkout `folder` of `repository` at `commit`.
const checkout = (folder: string, repository: string, commit: string): string[] => [
  `{ test -d ${folder}/.git || git clone --quiet ${repository} ${folder}; }`,
  `{ git -C ${folder} -c advice.detachedHead=false checkout --quiet ${commit} 2>/dev/null || { git -C ${folder} fetch --quiet origin && git -C ${folder} -c advice.detachedHead=false checkout --quiet ${commit}; }; }`,
];

// The setup's steps, run in the voice's place on the node.
export function setupSteps(): string {
  const { applio, supertonic, pyloudnorm, hearing } = environment;

  return [
    uvStep,
    ...checkout("applio", applio.repository, applio.commit),
    // In a subshell of its own, so the exit code is written beside the log rather than in the checkout.
    `(${[
      "cd applio",
      certExports,
      patience,
      `~/.local/bin/uv venv --quiet --allow-existing --python ${applio.python} .venv`,
      `~/.local/bin/uv pip install --python .venv/bin/python -r ${applio.requirements} supertonic==${supertonic.version} pyloudnorm==${pyloudnorm.version} --extra-index-url ${applio.torch_index} --index-strategy unsafe-best-match`,
      // Supertonic asks for `onnxruntime`, which shares its folder with the card's build: it goes first, and the card's
      // build is written anew over what its removal took.
      "~/.local/bin/uv pip uninstall --python .venv/bin/python onnxruntime",
      `~/.local/bin/uv pip install --python .venv/bin/python --reinstall-package onnxruntime-gpu onnxruntime-gpu==${supertonic.onnxruntime_gpu}`,
      // Applio's embedder and pitch models, then Supertonic's and the hearing model's, so no call waits on a download.
      ".venv/bin/python -m rvc.lib.tools.prerequisites_download --models",
      `SUPERTONIC_CACHE_DIR="$HOME/${supertonicPlace}" SUPERTONIC_MODEL_REVISION=${supertonic.revision} .venv/bin/python -c "from supertonic import TTS; TTS()"`,
      `.venv/bin/python -c "from huggingface_hub import snapshot_download; snapshot_download('${hearing.model}', revision='${hearing.revision}', cache_dir='$HOME/${hearingPlace}', allow_patterns=['*.json', '*.txt', '*.jinja', 'model.safetensors'])"`,
    ].join(" && ")})`,
  ].join(" && ");
}

// The reader's setup steps, run in the voice's place on the node.
export function readerSteps(): string {
  const { reader } = environment;

  return [
    uvStep,
    ...checkout("fish-speech", reader.repository, reader.commit),
    `(${[
      "cd fish-speech",
      certExports,
      patience,
      `~/.local/bin/uv sync --frozen --python ${reader.python} --extra ${reader.extra} ${reader.leave_out.map((name) => `--no-install-package ${name}`).join(" ")}`,
      // After the sync, which removes what the lockfile does not name; no dependencies, so the locked torch stays.
      `~/.local/bin/uv pip install --python .venv/bin/python --no-deps torchao==${reader.torchao}`,
    ].join(" && ")})`,
  ].join(" && ");
}

const digest = (text: string): string => createHash("sha256").update(text).digest("hex");

export const speechDigest = (): string => digest(setupSteps());

export const readerDigest = (): string => digest(readerSteps() + JSON.stringify(environment.reader.weights.file.map((file) => [file.name, file.sha256])));

// The environment a node is to stand on; with no reading voice it is the speech server's alone.
export function environmentDigest(reading: boolean): string {
  return reading ? digest(speechDigest() + readerDigest()) : speechDigest();
}

// The reader's weights on this machine: the pinned revision's snapshot in the account's Hugging Face cache.
export function weightsSnapshot(): string {
  const { repository, revision } = environment.reader.weights;
  const hub = process.env.HF_HUB_CACHE ?? join(process.env.HF_HOME ?? join(homedir(), ".cache/huggingface"), "hub");

  return join(hub, `models--${repository.replace("/", "--")}`, "snapshots", revision);
}

// Each file of this machine hashed once, however many nodes ask for it.
const localDigests = new Map<string, Promise<string>>();

async function checkedSource(snapshot: string, file: WeightFile): Promise<string> {
  const path = join(snapshot, file.name);

  if (existsSync(path) && statSync(path).size === file.bytes) {
    const found = localDigests.get(path) ?? digestOf(path);

    localDigests.set(path, found);

    if ((await found) === file.sha256) {
      return path;
    }
  }

  throw new NodeRefused(`${path} is missing or is not the file synth/speech.toml declares; fetch that revision into this machine's Hugging Face cache first`);
}

// The weights carried to the node: each file only where the node's copy is missing or its digest differs.
export async function placeWeights(shell: NodeShell, files: readonly WeightFile[], snapshot: string, say: (what: string) => void): Promise<void> {
  const folder = `${await nodeHome(shell)}/${weightsPlace}`;

  await mustRun(shell, `mkdir -p ${shellWord(folder)}`);

  for (const file of files) {
    const standing = (await mustRun(shell, `sha256sum ${shellWord(`${folder}/${file.name}`)} 2>/dev/null | cut -c1-64 || true`)).trim();

    if (standing !== file.sha256) {
      say(`carrying ${file.name} (${(file.bytes / 2 ** 20).toFixed(0)} MiB)`);
      await carryFile(shell, await checkedSource(snapshot, file), folder, file.name, file.sha256);
    }
  }
}
