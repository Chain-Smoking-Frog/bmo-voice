// The speech server on its node: built, brought up to date, asked how it is, and given voices by name
// (docs/voice-plan.md, 「The speech server」).
//
//   bun scripts/voice-speech.ts setup  [--node <name>]   the node's Applio environment and the models
//   bun scripts/voice-speech.ts push   [--node <name>]   the server, the token and the unit; restarts it
//   bun scripts/voice-speech.ts sync   [--node <name>]   push, only where the stamp the last one left differs
//   bun scripts/voice-speech.ts health [--node <name>]   the server's models and voices
//   bun scripts/voice-speech.ts voices [--node <name>]   the installed voices
//   bun scripts/voice-speech.ts install <name> --from <folder> [--node <name>]
//       the folder's `voice.toml`, `model.pth` and `model.index` put on the node as the voice `<name>`
//
// The server is the one the settings' `[speech_server]` names: it listens on that address, and the node is the one it
// names where `--node` names none. With no such table, or no node named, `sync` does nothing. No push carries a
// voice: a voice stands on the node from its install on.

import { existsSync, readFileSync } from "node:fs";
import { basename, join } from "node:path";

import { awaitBuild, carryFile, digestOf, mustRun, nodeHome, shellWord, startBuild, untilAnswers } from "./lib/node-shell";
import { nodeSpeechVoices, releaseRoot, settings, speechTokenPath } from "./lib/settings";
import { keptNodeToken, speechVoiceLaying, VOICE_PLACE, VOICE_SERVICE, voiceNodeShell, voicePushStamp } from "./lib/voice-node";

import type { NodeShell } from "./lib/node-shell";

const usage = "usage: bun scripts/voice-speech.ts setup|push|sync|health|voices [--node <name>] | install <name> --from <folder> [--node <name>]";
const args = process.argv.slice(2);
const verb = args[0] ?? "";
const argValue = (name: string): string | null => {
  const at = args.indexOf(name);

  return at === -1 || at + 1 >= args.length ? null : (args[at + 1] as string);
};

const serverFile = join(releaseRoot, "synth/voice-speech.py");
const unit = "bmo-voice-speech.service";
// The model a voice's `voice.toml` names for this server, and the files a voice is made of.
const engine = "supertonic-rvc";
const voiceFiles = ["voice.toml", "model.pth", "model.index"];
// Where things stand under the account's home on the node.
const applioPlace = `${VOICE_PLACE}/applio`;
const supertonicPlace = `${VOICE_PLACE}/supertonic`;
const voicesPlace = `${VOICE_PLACE}/${nodeSpeechVoices}`;
const tokenPlace = `.config/${VOICE_PLACE}/speech.token`;
const stampPlace = `${VOICE_PLACE}/speech-pushed`;
// The machine's own certificate store, which the downloads are made to trust (`scripts/voice-node.ts`).
const systemCerts = "/etc/ssl/certs/ca-certificates.crt";
// How long one question of the running server waits for its answer before it counts as unanswered.
const askMs = 10_000;

interface Environment {
  applio: { repository: string; commit: string; requirements: string; torch_index: string; python: string };
  supertonic: { version: string; revision: string };
}

const environment = Bun.TOML.parse(readFileSync(join(releaseRoot, "synth/speech.toml"), "utf8")) as Environment;

function fail(why: string): never {
  console.error(`voice-speech: ${why}`);
  process.exit(1);
}

interface Node {
  name: string;
  shell: NodeShell;
}

const say = (node: Node, what: string): void => console.log(`voice-speech: ${node.name}: ${what}`);

const nodeName = (): string | null => argValue("--node") ?? settings().speech_server?.node ?? null;

async function theNode(): Promise<Node> {
  const name = nodeName();

  if (name === null) {
    fail("name the node with --node, or as `node` in the settings' [speech_server]");
  }

  return { name, shell: await voiceNodeShell(name) };
}

// The server's address as the settings give it, which it listens on and is asked at.
function address(): URL {
  const server = settings().speech_server;

  if (server === undefined) {
    fail("the settings name no [speech_server]");
  }

  const url = new URL(server.address);

  if (url.protocol !== "http:") {
    fail("[speech_server].address must be an http address: the speech server speaks plain HTTP");
  }

  return url;
}

function token(): string {
  const kept = keptNodeToken(speechTokenPath());

  if (typeof kept === "string") {
    fail(kept);
  }

  if (kept.made) {
    console.log(`voice-speech: made a token at ${speechTokenPath()}`);
  }

  return kept.token;
}

async function ask<T>(path: string): Promise<T> {
  const answer = await fetch(new URL(path, address()), {
    headers: { authorization: `Bearer ${token()}` },
    signal: AbortSignal.timeout(askMs),
  });

  if (!answer.ok) {
    throw new Error(`the server answered ${answer.status}`);
  }

  return (await answer.json()) as T;
}

const installedVoices = async (): Promise<string[]> => (await ask<{ voices: string[] }>("/v1/voices")).voices;

// The server asked from its own node, which no firewall between the machines stands in the way of; the token is read
// there and handed to curl on its standard input.
async function voicesOnNode(node: Node): Promise<string[]> {
  const url = shellWord(new URL("/v1/voices", address()).href);
  const said = await mustRun(node.shell, `printf 'header = "Authorization: Bearer %s"\\n' "$(cat ~/${tokenPlace})" | curl -sS -f --max-time ${askMs / 1000} -K - ${url}`);

  return (JSON.parse(said) as { voices: string[] }).voices;
}

function unitText(): string {
  const url = address();

  return [
    "[Unit]",
    "Description=Speech server (docs/voice-plan.md in the voice repository)",
    "After=network-online.target",
    "Wants=network-online.target",
    "",
    "[Service]",
    `WorkingDirectory=%h/${VOICE_PLACE}`,
    `ExecStart=%h/${applioPlace}/.venv/bin/python %h/${VOICE_PLACE}/voice-speech.py --voices %h/${voicesPlace} --applio %h/${applioPlace} --token-file %h/${tokenPlace} --listen ${url.hostname} --port ${url.port || "80"}`,
    // Under WSL the driver's libraries are kept here; a directory that is not there is passed over.
    "Environment=LD_LIBRARY_PATH=/usr/lib/wsl/lib",
    "Environment=PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/usr/lib/wsl/lib",
    // Declared to the node's card arbiter, which on a node reserved for another service ends a holder of the card
    // lock that names another.
    `Environment=BMO_CARD_SERVICE=${VOICE_SERVICE}`,
    `Environment=SUPERTONIC_CACHE_DIR=%h/${supertonicPlace}`,
    `Environment=SUPERTONIC_MODEL_REVISION=${environment.supertonic.revision}`,
    "Environment=PYTHONUNBUFFERED=1",
    "Environment=TQDM_DISABLE=1",
    "Restart=always",
    "RestartSec=5",
    "",
    "[Install]",
    "WantedBy=default.target",
    "",
  ].join("\n");
}

async function setup(): Promise<void> {
  const node = await theNode();
  const { applio, supertonic } = environment;
  const steps = [
    // uv into the account where it is missing, nothing written to the account's shell profile.
    "{ test -x ~/.local/bin/uv || curl -LsSf https://astral.sh/uv/install.sh | env UV_NO_MODIFY_PATH=1 sh; }",
    `{ test -d applio/.git || git clone --quiet ${applio.repository} applio; }`,
    `{ git -C applio -c advice.detachedHead=false checkout --quiet ${applio.commit} 2>/dev/null || { git -C applio fetch --quiet origin && git -C applio -c advice.detachedHead=false checkout --quiet ${applio.commit}; }; }`,
    // In a subshell of its own, so the exit code is written beside the log rather than in the checkout.
    `(${[
      "cd applio",
      `export UV_SYSTEM_CERTS=1 SSL_CERT_FILE=${systemCerts} REQUESTS_CA_BUNDLE=${systemCerts}`,
      `~/.local/bin/uv venv --quiet --allow-existing --python ${applio.python} .venv`,
      `~/.local/bin/uv pip install --python .venv/bin/python -r ${applio.requirements} supertonic==${supertonic.version} --extra-index-url ${applio.torch_index} --index-strategy unsafe-best-match`,
      // Applio's embedder and pitch models, then Supertonic's, so no line waits on a download.
      ".venv/bin/python -m rvc.lib.tools.prerequisites_download --models",
      `SUPERTONIC_CACHE_DIR="$HOME/${supertonicPlace}" SUPERTONIC_MODEL_REVISION=${supertonic.revision} .venv/bin/python -c "from supertonic import TTS; TTS()"`,
    ].join(" && ")})`,
  ].join(" && ");

  await startBuild(node.shell, VOICE_PLACE, "speech-setup", steps);
  say(node, `building on the node; its output is ~/${VOICE_PLACE}/speech-setup.log there`);
  await awaitBuild(node.shell, VOICE_PLACE, "speech-setup");
  say(node, `the environment of Applio@${applio.commit.slice(0, 8)} and supertonic ${supertonic.version} is on the node`);
}

function stampNow(): string {
  return voicePushStamp({ server: readFileSync(serverFile), unit: unitText(), token: token(), voices: [] });
}

async function push(node: Node): Promise<void> {
  const secret = token();
  const stamp = stampNow();
  const text = unitText();
  const home = await nodeHome(node.shell);

  await mustRun(node.shell, `test -x ~/${applioPlace}/.venv/bin/python || { echo "the speech server's environment is not on this node; run setup" >&2; exit 1; }`);
  await mustRun(node.shell, `mkdir -p ~/${voicesPlace} ~/.config/${VOICE_PLACE} ~/.config/systemd/user`);
  await node.shell.put(`${home}/${VOICE_PLACE}/voice-speech.py`, readFileSync(serverFile));
  await mustRun(node.shell, `umask 077 && cat > ~/${tokenPlace} && chmod 600 ~/${tokenPlace}`, `${secret}\n`);
  await mustRun(node.shell, `cat > ~/.config/systemd/user/${unit}`, text);
  await mustRun(node.shell, `systemctl --user daemon-reload && systemctl --user enable --quiet ${unit} && systemctl --user restart ${unit}`);
  say(node, `pushed and restarted ${unit} under ${home}`);

  const voices = await untilAnswers(node.shell, unit, () => voicesOnNode(node));

  say(node, `the server answers with ${voices.length === 0 ? "no voice installed" : `the voices ${voices.join(", ")}`}`);
  // The engine calls it across the network, which is asked once: a closed road would never open by waiting.
  await installedVoices().catch((error: unknown) => {
    throw new Error(`the server answers on its node but not from this machine at ${address().origin}: ${error instanceof Error ? error.message : String(error)}`);
  });
  // Only a server that answered is stamped, so a push that fell over short of it is still due.
  await mustRun(node.shell, `cat > ~/${stampPlace}`, `${stamp}\n`);
}

async function sync(): Promise<void> {
  if (settings().speech_server === undefined || nodeName() === null) {
    console.log("voice-speech: the settings name no speech server on a node, so there is nothing to do");

    return;
  }

  const node = await theNode();
  const standing = (await mustRun(node.shell, `cat ~/${stampPlace} 2>/dev/null || true`)).trim();

  if (standing === stampNow()) {
    say(node, "the node already holds what a push would bring");

    return;
  }

  say(node, `${standing === "" ? "the node carries no stamp" : "the node holds something else"}; pushing`);
  await push(node);
}

async function install(): Promise<void> {
  const name = args[1] ?? "";
  const from = argValue("--from");

  if (name === "" || name !== basename(name) || name.startsWith(".") || name.startsWith("--") || from === null) {
    fail("install takes a voice's name, one plain folder name, and --from <folder>");
  }

  const missing = voiceFiles.filter((file) => !existsSync(join(from, file)));

  if (missing.length > 0) {
    fail(`${from} holds no ${missing.join(" and no ")}`);
  }

  if ((Bun.TOML.parse(readFileSync(join(from, "voice.toml"), "utf8")) as { engine?: unknown }).engine !== engine) {
    fail(`${from}/voice.toml does not name the engine ${engine}`);
  }

  // Said before anything is carried: without the server's address the install could not be confirmed.
  address();

  const node = await theNode();
  const incoming = `${await nodeHome(node.shell)}/${voicesPlace}/.incoming-${name}`;

  // What an install left halfway is cleared before this one's files arrive.
  await mustRun(node.shell, `rm -rf ${shellWord(incoming)} && mkdir -p ${shellWord(incoming)}`);

  for (const file of voiceFiles) {
    say(node, `carrying ${file}`);
    await carryFile(node.shell, join(from, file), incoming, file, await digestOf(join(from, file)));
  }

  await mustRun(node.shell, speechVoiceLaying(voicesPlace, name));

  if (!(await installedVoices()).includes(name)) {
    throw new Error(`the server does not list ${name}: its voice.toml needs base_voice, language, f0_median_hz, index_rate and protect (the server's journal says which)`);
  }

  say(node, `${name} is installed and the server lists it`);
}

try {
  switch (verb) {
    case "setup":
      await setup();
      break;
    case "push":
      await push(await theNode());
      break;
    case "sync":
      await sync();
      break;
    case "health": {
      const models = (await ask<{ data: { id: string }[] }>("/v1/models")).data.map((model) => model.id);

      console.log(JSON.stringify({ models, voices: await installedVoices() }));
      break;
    }
    case "voices":
      console.log((await installedVoices()).join("\n"));
      break;
    case "install":
      await install();
      break;
    default:
      fail(usage);
  }
} catch (error) {
  fail(error instanceof Error ? error.message : String(error));
}

process.exit(0);
