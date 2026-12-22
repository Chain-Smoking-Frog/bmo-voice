// The speech server on every voice node: built, brought up to date, asked how it is, given voices by name and placed
// by the card arbiter (docs/voice-plan.md, 「The speech server」).
//
//   bun scripts/voice-speech.ts nodes   the voice node list
//   bun scripts/voice-speech.ts adapter install|uninstall|start|stop|health --node <name> --placed <name,...> | placed
//       the voice's adapter, which the card arbiter runs for every placement of the voice
//   bun scripts/voice-speech.ts setup  [--node <name>]   the node's Applio environment and the models, and where a
//       voice has a `[reading]` table the reader's environment and weights
//   bun scripts/voice-speech.ts push   [--node <name>]   the server, the voices, the token and the unit; restarts it
//   bun scripts/voice-speech.ts sync   [--node <name>]   set up what the node lacks or holds another of, then push
//                                                        where the stamp the last one left differs
//   bun scripts/voice-speech.ts health [--node <name>]   the server's models and voices
//   bun scripts/voice-speech.ts voices [--node <name>]   the installed voices
//   bun scripts/voice-speech.ts install <name> --from <folder> [--node <name>]
//       the folder's `voice.toml`, `model.pth` and `model.index`, with a reading voice's `reference.wav` and `lora.pt`,
//       kept as the voice `<name>`, the nodes set up where they lack what it needs, and pushed
//
// Every verb but nodes and adapter acts on every node of the voice node list, side by side, unless `--node` names
// one. The server listens on the address `[speech_server]` names, on each node's own loopback, and is asked only
// through that node's shell; with no such table `sync` does nothing.

import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync } from "node:fs";
import { basename, join } from "node:path";

import { awaitBuild, mustRun, nodeHome, shellWord, startBuild, untilAnswers } from "./lib/node-shell";
import { nodeSpeechVoices, releaseRoot, settings, speechTokenPath, speechVoicesFolder } from "./lib/settings";
import { applioPlace, environment, environmentDigest, hearingPlace, placeWeights, readerDigest, readerPlace, readerSteps, setupSteps, speechDigest, supertonicPlace, weightsPlace, weightsSnapshot } from "./lib/speech-environment";
import { nowSeconds, store } from "./lib/store";
import { anyNodeShell, keptNodeToken, VOICE_PLACE, VOICE_SERVICE, voiceNodeNames, voiceNodeShell, voicePushStamp, voicesLaying, voicesManifest, voicesPack } from "./lib/voice-node";

import type { NodeShell } from "./lib/node-shell";

const usage = "usage: bun scripts/voice-speech.ts nodes | adapter <verb> --node <name> --placed <name,...> | setup|push|sync|health|voices [--node <name>] | install <name> --from <folder> [--node <name>]";
const args = process.argv.slice(2);
const verb = args[0] ?? "";
const argValue = (name: string): string | null => {
  const at = args.indexOf(name);

  return at === -1 || at + 1 >= args.length ? null : (args[at + 1] as string);
};

const serverFile = join(releaseRoot, "synth/voice-speech.py");
// The server's own card-turn client, pushed beside it and imported by its name.
const turnFile = join(releaseRoot, "synth/card_turn.py");
// The level each piece is brought to, pushed and imported the same way.
const levelFile = join(releaseRoot, "synth/level.py");
// The widening of a read's pitch movement, pushed and imported the same way.
const intonationFile = join(releaseRoot, "synth/intonation.py");
// The reader of a `[reading]` voice, what it works out without torch, and the server's side of it.
const readingNames = ["narrator.py", "voice-reader.py", "reading.py", "effect.py"];
const readingFiles = (): Uint8Array[] => readingNames.map((name) => readFileSync(join(releaseRoot, "synth", name)));
const unit = "bmo-voice-speech.service";
// The retired Fish S2-Pro server's unit, which a push stops wherever a node still carries it.
const retiredUnit = "bmo-voice-server.service";
// The model a voice's `voice.toml` names for this server, and the files a voice is made of.
const engine = "supertonic-rvc";
const voiceFiles = ["voice.toml", "model.pth", "model.index"];
// What a voice with a `[reading]` table is made of besides: its delivery clip, and its adapter where it has one.
const referenceFile = "reference.wav";
const adapterFile = "lora.pt";
// Where things stand under the account's home on the node.
const voicesPlace = `${VOICE_PLACE}/${nodeSpeechVoices}`;
const tokenPlace = `.config/${VOICE_PLACE}/speech.token`;
const stampPlace = `${VOICE_PLACE}/speech-pushed`;
// Each build of the environment, and where the digest it was made of is left once it ended well.
const speechBuild = { name: "speech-setup", left: `${VOICE_PLACE}/speech-environment`, steps: setupSteps, digest: speechDigest };
const readerBuild = { name: "reader-setup", left: `${VOICE_PLACE}/reader-environment`, steps: readerSteps, digest: readerDigest };
// How long one question of the running server waits for its answer before it counts as unanswered.
const askMs = 10_000;
// How long the card policy call waits: a ban is answered only once the card stands empty, and the piece in
// hand on it can run a few seconds.
const cardAskMs = 30_000;

function fail(why: string): never {
  console.error(`voice-speech: ${why}`);
  process.exit(1);
}

interface Node {
  name: string;
  shell: NodeShell;
}

const say = (node: Node, what: string): void => console.log(`voice-speech: ${node.name}: ${what}`);

// The verb done on every node side by side, or on the one `--node` names. A node that could not be reached or refused
// is said and the others finish; the verb then fails, naming the ones that did.
async function everyNode(work: (node: Node) => Promise<void>): Promise<void> {
  const named = argValue("--node");
  const names = named === null ? await voiceNodeNames() : [named];

  if (names.length === 0) {
    console.log("voice-speech: the voice node list is empty, so no node is worked on");

    return;
  }

  const failed: string[] = [];

  await Promise.all(
    names.map(async (name) => {
      try {
        await work({ name, shell: await voiceNodeShell(name) });
      } catch (error) {
        failed.push(name);
        console.error(`voice-speech: ${name}: ${error instanceof Error ? error.message : String(error)}`);
      }
    }),
  );

  if (failed.length > 0) {
    fail(`${failed.sort().join(", ")} did not finish`);
  }
}

// The server's address as the settings give it, which it listens on and is asked at on its node.
function address(): URL {
  const server = settings().speech_server;

  if (server === undefined) {
    throw new Error("the settings name no [speech_server]");
  }

  const url = new URL(server.address);

  if (url.protocol !== "http:") {
    throw new Error("[speech_server].address must be an http address: the speech server speaks plain HTTP");
  }

  return url;
}

function token(): string {
  const kept = keptNodeToken(speechTokenPath());

  if (typeof kept === "string") {
    throw new Error(kept);
  }

  if (kept.made) {
    console.log(`voice-speech: made a token at ${speechTokenPath()}`);
  }

  return kept.token;
}

// The server asked from its own node, the one road to it; the token is read there and handed to curl on its standard
// input.
async function askOnNode<T>(node: Node, path: string): Promise<T> {
  const url = shellWord(new URL(path, address()).href);
  const said = await mustRun(node.shell, `printf 'header = "Authorization: Bearer %s"\\n' "$(cat ~/${tokenPlace})" | curl -sS -f --max-time ${askMs / 1000} -K - ${url}`);

  return JSON.parse(said) as T;
}

const installedVoices = async (node: Node): Promise<string[]> => (await askOnNode<{ voices: string[] }>(node, "/v1/voices")).voices;

const servedModels = async (node: Node): Promise<string[]> => (await askOnNode<{ data: { id: string }[] }>(node, "/v1/models")).data.map((model) => model.id);

const cardUse = async (node: Node): Promise<boolean> => (await askOnNode<{ use: boolean }>(node, "/v1/card")).use;

// The card policy set on the node's server: a ban empties the card before it is answered, an allowance brings
// the turn back. The unit is left alone either way, so the server keeps speaking on the processor meanwhile.
async function setCard(node: Node, use: boolean): Promise<void> {
  const url = shellWord(new URL("/v1/card", address()).href);
  await mustRun(node.shell, `printf 'header = "Authorization: Bearer %s"\\n' "$(cat ~/${tokenPlace})" | curl -sS -f --max-time ${cardAskMs / 1000} -K - -X POST --data ${shellWord(JSON.stringify({ use }))} ${url}`);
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
    `ExecStart=%h/${applioPlace}/.venv/bin/python %h/${VOICE_PLACE}/voice-speech.py --voices %h/${voicesPlace} --applio %h/${applioPlace} --token-file %h/${tokenPlace} --listen ${url.hostname} --port ${url.port || "80"} --reader %h/${readerPlace} --weights %h/${weightsPlace} --compiled %h/${VOICE_PLACE}/compiled`,
    // Under WSL the driver's libraries are kept here; a directory that is not there is passed over.
    "Environment=LD_LIBRARY_PATH=/usr/lib/wsl/lib",
    "Environment=PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/usr/lib/wsl/lib",
    // Declared to the node's card arbiter, which on a node reserved for another service ends a holder of the card
    // lock that names another.
    `Environment=BMO_CARD_SERVICE=${VOICE_SERVICE}`,
    `Environment=SUPERTONIC_CACHE_DIR=%h/${supertonicPlace}`,
    `Environment=SUPERTONIC_MODEL_REVISION=${environment.supertonic.revision}`,
    `Environment=HEARING_CACHE_DIR=%h/${hearingPlace}`,
    `Environment=HEARING_MODEL=${environment.hearing.model}`,
    `Environment=HEARING_MODEL_REVISION=${environment.hearing.revision}`,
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

// Whether a voice folder's `voice.toml` has a `[reading]` table; one that does not read is no voice, as the server holds.
function reads(folder: string): boolean {
  try {
    return (Bun.TOML.parse(readFileSync(join(folder, "voice.toml"), "utf8")) as { reading?: unknown }).reading !== undefined;
  } catch {
    return false;
  }
}

// Whether the data root holds a voice the reader speaks.
function readingWanted(): boolean {
  const folder = speechVoicesFolder();

  return existsSync(folder) && readdirSync(folder).some((name) => !name.startsWith(".") && reads(join(folder, name)));
}

// One build run on the node, `meanwhile` done beside it; its digest is left only once both ended well.
async function build(node: Node, what: typeof speechBuild, meanwhile: () => Promise<void> = async () => {}): Promise<void> {
  await startBuild(node.shell, VOICE_PLACE, what.name, what.steps());
  say(node, `building on the node; its output is ~/${VOICE_PLACE}/${what.name}.log there`);
  await meanwhile();
  await awaitBuild(node.shell, VOICE_PLACE, what.name);
  // The stamp is emptied, so the next sync restarts a server still running on the environment as it was.
  await mustRun(node.shell, `: > ~/${stampPlace} && cat > ~/${what.left}`, `${what.digest()}\n`);
}

async function buildSpeech(node: Node): Promise<void> {
  const { applio, supertonic } = environment;

  await build(node, speechBuild);
  say(node, `the environment of Applio@${applio.commit.slice(0, 8)} and supertonic ${supertonic.version} is on the node`);
}

async function buildReader(node: Node): Promise<void> {
  const { commit, weights } = environment.reader;

  await build(node, readerBuild, () => placeWeights(node.shell, weights.file, weightsSnapshot(), (what) => say(node, what)));
  say(node, `the reader of fish-speech@${commit.slice(0, 8)} and ${weights.repository}@${weights.revision.slice(0, 8)} is on the node`);
}

async function setup(node: Node): Promise<void> {
  await buildSpeech(node);

  if (readingWanted()) {
    await buildReader(node);
  }
}

// Whether a build stands as it would be made now: one that ended early leaves the interpreter and no exit of 0, and
// one of other steps leaves another digest.
async function stands(node: Node, what: typeof speechBuild, checkoutPlace: string): Promise<boolean> {
  const said = await mustRun(node.shell, `test -x ~/${checkoutPlace}/.venv/bin/python && [ "$(cat ~/${VOICE_PLACE}/${what.name}.code 2>/dev/null)" = 0 ] && cat ~/${what.left} 2>/dev/null || true`);

  return said.trim() === what.digest();
}

// What the node lacks of its environment built, and nothing that stands: the server running on it goes on speaking.
async function prepare(node: Node): Promise<void> {
  if (!(await stands(node, speechBuild, applioPlace))) {
    await buildSpeech(node);
  }

  if (readingWanted() && !(await stands(node, readerBuild, readerPlace))) {
    await buildReader(node);
  }
}

// What a push would bring a node now, as the stamp it leaves there.
function stampNow(): string {
  return voicePushStamp({ server: readFileSync(serverFile), turn: readFileSync(turnFile), level: readFileSync(levelFile), intonation: readFileSync(intonationFile), reading: readingFiles(), unit: unitText(), environment: environmentDigest(readingWanted()), token: token(), voices: voicesManifest(speechVoicesFolder()) });
}

// The data root's speech voices, packed once for every node a verb pushes to.
let packed: Uint8Array | null = null;

function voicesPacked(): Uint8Array {
  if (packed === null) {
    mkdirSync(speechVoicesFolder(), { recursive: true });
    packed = voicesPack(speechVoicesFolder());
  }

  return packed;
}

async function push(node: Node): Promise<void> {
  const secret = token();
  // Taken before the pack, so a file written while it is packed makes the stamp older than the node rather than
  // newer, and the next sync brings it.
  const stamp = stampNow();
  const voices = voicesPacked();
  const text = unitText();
  const home = await nodeHome(node.shell);

  await mustRun(node.shell, `test -x ~/${applioPlace}/.venv/bin/python || { echo "the speech server's environment is not on this node; run setup" >&2; exit 1; }`);
  await mustRun(node.shell, `mkdir -p ~/${VOICE_PLACE} ~/.config/${VOICE_PLACE} ~/.config/systemd/user`);
  await node.shell.put(`${home}/${VOICE_PLACE}/voice-speech.py`, readFileSync(serverFile));
  await node.shell.put(`${home}/${VOICE_PLACE}/card_turn.py`, readFileSync(turnFile));
  await node.shell.put(`${home}/${VOICE_PLACE}/level.py`, readFileSync(levelFile));
  await node.shell.put(`${home}/${VOICE_PLACE}/intonation.py`, readFileSync(intonationFile));

  for (const [at, file] of readingFiles().entries()) {
    await node.shell.put(`${home}/${VOICE_PLACE}/${readingNames[at]}`, file);
  }

  await node.shell.put(`${home}/${voicesPlace}.tar`, voices);
  await mustRun(node.shell, voicesLaying(VOICE_PLACE, nodeSpeechVoices));
  await mustRun(node.shell, `umask 077 && cat > ~/${tokenPlace} && chmod 600 ~/${tokenPlace}`, `${secret}\n`);
  await mustRun(node.shell, `cat > ~/.config/systemd/user/${unit}`, text);
  await mustRun(node.shell, `systemctl --user daemon-reload && systemctl --user enable --quiet ${unit} && systemctl --user restart ${unit}`);
  say(node, `pushed and restarted ${unit} under ${home}`);

  const standing = await untilAnswers(node.shell, unit, () => installedVoices(node));

  say(node, `the server answers with ${standing.length === 0 ? "no voice installed" : `the voices ${standing.join(", ")}`}`);
  // Only a server that answered is stamped, so a push that fell over short of it is still due.
  await mustRun(node.shell, `cat > ~/${stampPlace}`, `${stamp}\n`);
}

async function sync(node: Node): Promise<void> {
  // Ahead of the build, so a node whose build fails does not go on running it.
  await mustRun(node.shell, `if [ -f ~/.config/systemd/user/${retiredUnit} ]; then systemctl --user disable --quiet --now ${retiredUnit}; fi`);

  await prepare(node);

  const standing = (await mustRun(node.shell, `cat ~/${stampPlace} 2>/dev/null || true`)).trim();

  if (standing === stampNow()) {
    say(node, "the node already holds what a push would bring");

    return;
  }

  say(node, `${standing === "" ? "the node carries no stamp" : "the node holds something else"}; pushing`);
  await push(node);
}

// The voice taken into the data root's speech voices, whole or not at all, then pushed to the nodes.
async function install(): Promise<void> {
  const name = args[1] ?? "";
  const from = argValue("--from");

  if (name === "" || name !== basename(name) || name.startsWith(".") || name.startsWith("--") || from === null) {
    fail("install takes a voice's name, one plain folder name, and --from <folder>");
  }

  const reading = reads(from);
  const needed = reading ? [...voiceFiles, referenceFile] : voiceFiles;
  const missing = needed.filter((file) => !existsSync(join(from, file)));

  if (missing.length > 0) {
    fail(`${from} holds no ${missing.join(" and no ")}`);
  }

  if ((Bun.TOML.parse(readFileSync(join(from, "voice.toml"), "utf8")) as { engine?: unknown }).engine !== engine) {
    fail(`${from}/voice.toml does not name the engine ${engine}`);
  }

  const files = reading && existsSync(join(from, adapterFile)) ? [...needed, adapterFile] : needed;

  // Said before anything is kept: without the server's address the install could not be confirmed.
  address();

  const folder = speechVoicesFolder();
  const incoming = join(folder, `.incoming-${name}`);

  // What an install left halfway is cleared before this one's files arrive.
  rmSync(incoming, { recursive: true, force: true });
  mkdirSync(incoming, { recursive: true });

  for (const file of files) {
    copyFileSync(join(from, file), join(incoming, file));
  }

  rmSync(join(folder, name), { recursive: true, force: true });
  renameSync(incoming, join(folder, name));
  console.log(`voice-speech: ${name} is kept under ${folder}`);

  await everyNode(async (node) => {
    await prepare(node);
    await push(node);

    if (!(await installedVoices(node)).includes(name)) {
      throw new Error(`the server does not list ${name}: its voice.toml needs base_voice, language, f0_median_hz, index_rate and protect, and a speed or intonation it gives, and every value of its [reading] and [effect] tables, must be within range (the server's journal says which)`);
    }

    say(node, `${name} is installed and the server lists it`);
  });
}

// The voice node list, shown. Which nodes it holds is the card arbiter's to change, through the adapter below.
async function nodes(): Promise<void> {
  const names = await voiceNodeNames();

  console.log(names.length === 0 ? "voice-speech: the list is empty; no line is spoken" : names.join("\n"));
}

// What the voice's adapter answers the card arbiter, the same shape for every verb (the arbiter's
// docs/placement.md, 「An adapter's verbs」).
interface AdapterAnswer {
  ok: boolean;
  node: string | null;
  state: "running" | "stopped" | "absent" | "failing" | null;
  detail: string;
  nodes?: string[];
}

// The node list brought in step with the card arbiter's placed nodes: the nodes it no longer names taken off, the
// ones it names and the list lacks put last, in its order.
async function listAs(placed: readonly string[]): Promise<void> {
  const standing = await voiceNodeNames();

  for (const name of standing.filter((one) => !placed.includes(one))) {
    await store().removeVoiceNode(name);
  }

  for (const name of placed.filter((one) => !standing.includes(one))) {
    await store().addVoiceNode(name, nowSeconds());
  }
}

// One verb of the voice's adapter for the card arbiter.
async function adapterAnswer(asked: string, node: string | null, placed: readonly string[]): Promise<AdapterAnswer> {
  if (asked === "placed") {
    return { ok: true, node: null, state: null, detail: "", nodes: await voiceNodeNames() };
  }

  if (node === null) {
    return { ok: false, node, state: null, detail: `${asked} needs --node` };
  }

  const listed = (await voiceNodeNames()).includes(node);

  switch (asked) {
    case "install": {
      await listAs(placed.includes(node) ? placed : [...placed, node]);
      const at: Node = { name: node, shell: await voiceNodeShell(node) };

      await sync(at);
      // A node taken off and placed again already holds what a push would bring, with its unit stopped.
      await mustRun(at.shell, `systemctl --user enable --quiet --now ${unit}`);

      const models = await untilAnswers(at.shell, unit, () => servedModels(at));
      await setCard(at, true);

      return { ok: true, node, state: "running", detail: `the server answers with the model ${models.join(", ")}` };
    }
    case "uninstall": {
      await listAs(placed.filter((one) => one !== node));
      await mustRun(await anyNodeShell(node), `systemctl --user disable --now ${unit}`);
      console.log(`voice-speech: ${node}: off the list, ${unit} stopped and kept from starting; its files stay`);

      return { ok: true, node, state: "stopped", detail: "" };
    }
    // The voice yields its card by its process (the arbiter's docs/placement.md, 「Yielding by the process」):
    // the server holds the card through its turn and lets go when the card policy says, so `stop` bans the card
    // and leaves the unit standing, and `start` brings the unit up and allows the card back.
    case "start": {
      const at: Node = { name: node, shell: await anyNodeShell(node) };

      await mustRun(at.shell, `systemctl --user start ${unit}`);
      await untilAnswers(at.shell, unit, () => setCard(at, true));

      return { ok: true, node, state: "running", detail: "" };
    }
    case "stop": {
      await setCard({ name: node, shell: await anyNodeShell(node) }, false);

      return { ok: true, node, state: "stopped", detail: "" };
    }
    case "health": {
      if (!listed) {
        return { ok: true, node, state: "absent", detail: `${node} is not on the voice node list` };
      }

      try {
        const at: Node = { name: node, shell: await voiceNodeShell(node) };

        // A banned card is the stopped state of a service that yields by its process: saying `running` here
        // would have the master stop the server again at every round.
        if (!(await cardUse(at))) {
          return { ok: true, node, state: "stopped", detail: "the card is banned; the server speaks on the processor" };
        }

        return { ok: true, node, state: "running", detail: JSON.stringify({ models: await servedModels(at), voices: await installedVoices(at) }) };
      } catch (error) {
        return { ok: true, node, state: "failing", detail: error instanceof Error ? error.message : String(error) };
      }
    }
    default:
      return { ok: false, node, state: null, detail: `the adapter's verbs are install, uninstall, start, stop, health and placed, not ${asked}` };
  }
}

// The voice's adapter: the verb read, done, and the answer written as the last line.
async function adapter(): Promise<void> {
  const node = argValue("--node");
  const placed = (argValue("--placed") ?? "").split(",").filter((one) => one !== "");
  let answer: AdapterAnswer;

  try {
    answer = await adapterAnswer(args[1] ?? "", node, placed);
  } catch (error) {
    answer = { ok: false, node, state: null, detail: error instanceof Error ? error.message : String(error) };
  }

  console.log(JSON.stringify(answer));
  process.exit(answer.ok ? 0 : 1);
}

try {
  switch (verb) {
    case "nodes":
      await nodes();
      break;
    case "adapter":
      await adapter();
      break;
    case "setup":
      await everyNode(setup);
      break;
    case "push":
      await everyNode(push);
      break;
    case "sync":
      if (settings().speech_server === undefined) {
        console.log("voice-speech: the settings name no [speech_server], so there is nothing to do");
      } else {
        await everyNode(sync);
      }
      break;
    case "health":
      await everyNode(async (node) => say(node, JSON.stringify({ models: await servedModels(node), voices: await installedVoices(node) })));
      break;
    case "voices":
      await everyNode(async (node) => say(node, (await installedVoices(node)).join(", ") || "no voice installed"));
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
