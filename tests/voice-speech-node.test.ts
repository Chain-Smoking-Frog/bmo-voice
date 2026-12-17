// The speech server is asked through its node alone (docs/voice-plan.md, 「The speech server」): the script runs against
// a stand-in node service and hub whose commands run by bash in a node's home, where only the node's curl has a road
// to the address the settings name.

import { afterEach, beforeEach, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const script = join(import.meta.dir, "../scripts/voice-speech.ts");
// Nothing on this machine listens here.
const address = "127.0.0.1:1";

let scratch: string;
let home: string;
let hub: ReturnType<typeof Bun.serve>;
let running: ReturnType<typeof Bun.spawn> | null = null;

function write(path: string, text: string, mode = 0o600): void {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
  chmodSync(path, mode);
}

const events = (...sent: [string, object][]): Response =>
  new Response(sent.map(([event, data]) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`).join(""));

const chunk = (bytes: ArrayBuffer): object => ({ chunk: { base64: Buffer.from(bytes).toString("base64") } });

async function exec(request: Request): Promise<Response> {
  const { command, env } = (await request.json()) as { command: string; env: Record<string, string> };
  const ran = Bun.spawn(["bash", "-c", command], {
    env: { ...env, HOME: home, PATH: `${join(scratch, "bin")}:${process.env.PATH}` },
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, code] = await Promise.all([new Response(ran.stdout).arrayBuffer(), new Response(ran.stderr).arrayBuffer(), ran.exited]);

  return events(["stdout", chunk(stdout)], ["stderr", chunk(stderr)], ["exit", { code }]);
}

// The speech server, which knows the token as the node's own copy holds it.
function speech(request: Request, path: string): Response {
  const token = readFileSync(join(home, ".config/bmo-voice/speech.token"), "utf8").trim();

  if (request.headers.get("authorization") !== `Bearer ${token}`) {
    return new Response("", { status: 401 });
  }

  return Response.json(path === "/v1/models" ? { data: [{ id: "supertonic-rvc" }] } : { voices: readdirSync(join(home, "bmo-voice/speech-voices")).sort() });
}

async function run(...args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
  const ran = Bun.spawn([process.execPath, script, ...args], {
    env: { ...process.env, BMO_VOICE_SETTINGS: join(scratch, "settings.toml") },
    stdout: "pipe",
    stderr: "pipe",
  });
  running = ran;
  const [stdout, stderr, code] = await Promise.all([new Response(ran.stdout).text(), new Response(ran.stderr).text(), ran.exited]);

  return { code, stdout, stderr };
}

beforeEach(() => {
  scratch = mkdtempSync(join(tmpdir(), "voice-speech-node-"));
  home = join(scratch, "home");
  write(join(home, ".config/bmo-voice/speech.token"), "the-node-copy\n");
  mkdirSync(join(home, "bmo-voice/speech-voices/standing"), { recursive: true });

  hub = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const url = new URL(request.url);

      if (url.pathname === "/nodes/n/target") {
        return Response.json({ kind: "hub", hubAddress: hub.url.origin, hubTokenFile: join(scratch, "hub.env"), agentName: "n", role: "voice" });
      }
      if (url.pathname === "/exec") return await exec(request);
      if (url.pathname === "/upload") {
        writeFileSync(url.searchParams.get("path") as string, new Uint8Array(await request.arrayBuffer()));

        return events(["completed", {}]);
      }

      return speech(request, url.pathname);
    },
  });

  write(join(scratch, "hub.env"), "JAKE_CONTROL_TOKEN=hub-token\n");
  write(join(scratch, "bin/curl"), `#!/bin/bash\nexec ${Bun.which("curl")} "\${@/${address}/127.0.0.1:${hub.port}}"\n`, 0o755);
  write(join(scratch, "settings.toml"), [
    'database = "postgres:///unused"',
    `data_root = "${join(scratch, "data")}"`,
    "[units.node]",
    `address = "${hub.url.origin}"`,
    "[speech_server]",
    `address = "http://${address}"`,
    'node = "n"',
    "",
  ].join("\n"));
});

afterEach(async () => {
  running?.kill();
  await running?.exited;
  await hub.stop(true);
  rmSync(scratch, { recursive: true, force: true });
});

test("health and voices are the answers the server gives on its node", async () => {
  const health = await run("health");

  expect(health.stderr).toBe("");
  expect(JSON.parse(health.stdout)).toEqual({ models: ["supertonic-rvc"], voices: ["standing"] });
  expect((await run("voices")).stdout).toBe("standing\n");
});

test("an install is confirmed by the voices the server lists on its node", async () => {
  const from = join(scratch, "a voice");
  write(join(from, "voice.toml"), 'engine = "supertonic-rvc"\n');
  write(join(from, "model.pth"), "weights");
  write(join(from, "model.index"), "index");

  const installed = await run("install", "added", "--from", from);

  expect(installed.stderr).toBe("");
  expect(installed.stdout).toContain("added is installed and the server lists it");
});

test("a push ends once the server answers on its node, with no road to it from this machine", async () => {
  write(join(home, "bmo-voice/applio/.venv/bin/python"), "", 0o755);
  write(join(scratch, "bin/systemctl"), "#!/bin/sh\n", 0o755);

  const pushed = await run("push");

  expect(pushed.stderr).toBe("");
  expect(pushed.code).toBe(0);
  expect(existsSync(join(home, "bmo-voice/speech-pushed"))).toBe(true);
});
