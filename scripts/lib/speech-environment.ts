// The speech server's environment on a voice node, as `synth/speech.toml` pins it: the steps a setup runs there, and
// the digest a node is told apart by.

import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { releaseRoot } from "./settings";
import { VOICE_PLACE } from "./voice-node";

interface Environment {
  applio: { repository: string; commit: string; requirements: string; torch_index: string; python: string };
  supertonic: { version: string; onnxruntime_gpu: string; revision: string };
  pyloudnorm: { version: string };
  hearing: { model: string; revision: string };
}

export const environment = Bun.TOML.parse(readFileSync(join(releaseRoot, "synth/speech.toml"), "utf8")) as Environment;

// Where the environment stands under the account's home on the node.
export const applioPlace = `${VOICE_PLACE}/applio`;
export const supertonicPlace = `${VOICE_PLACE}/supertonic`;
export const hearingPlace = `${VOICE_PLACE}/hearing`;

// The machine's own certificate store. A node may stand behind a proxy that signs what it passes with a certificate
// only that store trusts, so the downloads are made to trust it rather than the bundles uv and Python carry.
const systemCerts = "/etc/ssl/certs/ca-certificates.crt";

// The setup's steps, run in the voice's place on the node.
export function setupSteps(): string {
  const { applio, supertonic, pyloudnorm, hearing } = environment;

  return [
    // uv into the account where it is missing, nothing written to the account's shell profile.
    "{ test -x ~/.local/bin/uv || curl -LsSf https://astral.sh/uv/install.sh | env UV_NO_MODIFY_PATH=1 sh; }",
    `{ test -d applio/.git || git clone --quiet ${applio.repository} applio; }`,
    `{ git -C applio -c advice.detachedHead=false checkout --quiet ${applio.commit} 2>/dev/null || { git -C applio fetch --quiet origin && git -C applio -c advice.detachedHead=false checkout --quiet ${applio.commit}; }; }`,
    // In a subshell of its own, so the exit code is written beside the log rather than in the checkout.
    `(${[
      "cd applio",
      `export UV_SYSTEM_CERTS=1 SSL_CERT_FILE=${systemCerts} REQUESTS_CA_BUNDLE=${systemCerts}`,
      // The largest wheels take minutes on a slow link, past uv's 30 s and 3 retries.
      "export UV_HTTP_TIMEOUT=600 UV_HTTP_RETRIES=8",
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

export function environmentDigest(): string {
  return createHash("sha256").update(setupSteps()).digest("hex");
}
