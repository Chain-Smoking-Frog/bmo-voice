import { createHash } from "node:crypto";

import { hubDownload, hubExec, hubUpload } from "./hub";
import { nodeLogin } from "./node";

import type { HubTarget, NodeTarget } from "./node";

// A node's own shell, the one way the voice server on a node is built, fed and asked: a command run there as bash
// runs it, with bytes on its standing input, and a whole file carried either way. An ssh node answers over the
// batch login the node service gives for it, a hub node through its hub's exec and file transfer, so what stands
// on a node never asks which kind it is on. A node whose login answers in PowerShell runs no bash command and is
// out of reach.

export interface ShellRun {
  // The command's own exit; null where it was stopped rather than ended.
  code: number | null;
  stdout: string;
  stderr: string;
}

// The node could not be reached, or would not carry what it was handed: its shell never ran the command, or the
// file never arrived. A command that ran and failed is a ShellRun, not this.
export class NodeShellError extends Error {
  constructor(detail: string) {
    super(detail);
    this.name = "NodeShellError";
  }
}

export interface NodeShell {
  run(command: string, input?: Uint8Array | string): Promise<ShellRun>;
  // Both take an absolute path on the node.
  put(path: string, bytes: Uint8Array): Promise<void>;
  get(path: string): Promise<Uint8Array>;
}

// A word as one word of a POSIX shell line: wrapped in single quotes, each single quote it holds closed, escaped
// and reopened.
export function shellWord(text: string): string {
  return `'${text.replaceAll("'", `'\\''`)}'`;
}

function bytesOf(input: Uint8Array | string): Uint8Array {
  return typeof input === "string" ? new TextEncoder().encode(input) : input;
}

// ssh reports its own failure to connect, log in or keep the channel as 255; every other code is the command's.
const SSH_FAILED = 255;

interface SshRun {
  code: number | null;
  stdout: Uint8Array;
  stderr: string;
}

class SshShell implements NodeShell {
  // `login` is the node service's batch login, every argument ahead of the command.
  constructor(private readonly login: readonly string[], private readonly host: string) {}

  // One batch login running `command` as bash reads it, whatever shell the account logs into, with `input` on its
  // standing input.
  private async spawn(command: string, input?: Uint8Array): Promise<SshRun> {
    let run: ReturnType<typeof Bun.spawn>;

    try {
      run = Bun.spawn(["ssh", ...this.login, `bash -c ${shellWord(command)}`], {
        stdin: input === undefined ? "ignore" : Buffer.from(input),
        stdout: "pipe",
        stderr: "pipe",
      });
    } catch (error) {
      throw new NodeShellError(`ssh could not be started: ${error instanceof Error ? error.message : String(error)}`);
    }

    const [stdout, stderr, code] = await Promise.all([
      new Response(run.stdout as ReadableStream).arrayBuffer().then((buffer) => new Uint8Array(buffer)),
      new Response(run.stderr as ReadableStream).text(),
      run.exited,
    ]);

    if (code === SSH_FAILED) {
      throw new NodeShellError(`ssh to ${this.host} failed: ${stderr.trim().slice(-300)}`);
    }

    return { code: run.signalCode === null ? code : null, stdout, stderr };
  }

  async run(command: string, input?: Uint8Array | string): Promise<ShellRun> {
    const ran = await this.spawn(command, input === undefined ? undefined : bytesOf(input));

    return { code: ran.code, stdout: new TextDecoder().decode(ran.stdout), stderr: ran.stderr };
  }

  async put(path: string, bytes: Uint8Array): Promise<void> {
    const ran = await this.spawn(`cat > ${shellWord(path)}`, bytes);

    if (ran.code !== 0) {
      throw new NodeShellError(`${path} could not be written on ${this.host}: ${ran.stderr.trim().slice(-300)}`);
    }
  }

  async get(path: string): Promise<Uint8Array> {
    const ran = await this.spawn(`cat ${shellWord(path)}`);

    if (ran.code !== 0) {
      throw new NodeShellError(`${path} could not be read on ${this.host}: ${ran.stderr.trim().slice(-300)}`);
    }

    return ran.stdout;
  }
}

// A hub exec carries no standing input, so what a command reads there comes in the environment overlay and is
// decoded in front of it. Linux holds one variable to 128 KiB; what is larger goes up as a file.
const INPUT_MOST = 96 * 1024;

class HubShell implements NodeShell {
  constructor(private readonly target: HubTarget) {}

  async run(command: string, input?: Uint8Array | string): Promise<ShellRun> {
    const env: Record<string, string> = {};
    let text = `{\n${command}\n} < /dev/null`;

    if (input !== undefined) {
      const encoded = Buffer.from(bytesOf(input)).toString("base64");

      if (encoded.length > INPUT_MOST) {
        throw new NodeShellError(`${encoded.length} bytes of standing input is more than a hub node's command carries; send it as a file`);
      }

      env.BMO_NODE_INPUT = encoded;
      text = `printf '%s' "$BMO_NODE_INPUT" | base64 -d | {\n${command}\n}`;
    }

    const lines: string[] = [];
    const end = await hubExec(this.target, { command: text, env }, (line) => void lines.push(line));

    if (end.kind === "error") {
      throw new NodeShellError(end.detail);
    }

    return { code: end.code, stdout: lines.join("\n"), stderr: end.stderr };
  }

  async put(path: string, bytes: Uint8Array): Promise<void> {
    const end = await hubUpload(this.target, path, bytes);

    if (end.kind === "error") {
      throw new NodeShellError(`${path} could not be written on ${this.target.agentName}: ${end.detail}`);
    }
  }

  async get(path: string): Promise<Uint8Array> {
    const end = await hubDownload(this.target, path);

    if (end.kind === "error") {
      throw new NodeShellError(`${path} could not be read on ${this.target.agentName}: ${end.detail}`);
    }

    return end.bytes;
  }
}

// A node whose login answers in PowerShell: every verb is refused as the node out of reach.
class PowerShellNode implements NodeShell {
  constructor(private readonly address: string) {}

  private refusal(): NodeShellError {
    return new NodeShellError(`${this.address} answers in Windows PowerShell and runs no bash command`);
  }

  run(): Promise<ShellRun> {
    return Promise.reject(this.refusal());
  }

  put(): Promise<void> {
    return Promise.reject(this.refusal());
  }

  get(): Promise<Uint8Array> {
    return Promise.reject(this.refusal());
  }
}

// The shell of the node a name and its target name. An ssh node is reached over the batch login the node service
// gives for it; one it gives none for is out of reach.
export async function nodeShell(name: string, target: NodeTarget): Promise<NodeShell> {
  if (target.kind === "hub") return new HubShell(target);
  if (target.shell === "powershell") return new PowerShellNode(`${target.host}:${target.port}`);

  const login = await nodeLogin(name);

  if (login === null) {
    throw new NodeShellError(`${name} has no SSH route`);
  }

  return new SshShell(login, target.host);
}

// The account's home on the node, which every absolute path a file is carried to is built on.
export async function nodeHome(shell: NodeShell): Promise<string> {
  const ran = await shell.run(`printf '%s\\n' "$HOME"`);
  const home = ran.stdout.trim();

  if (ran.code !== 0 || !home.startsWith("/")) {
    throw new NodeShellError(`the node did not say where its home is: ${ran.stderr.trim().slice(-300)}`);
  }

  return home;
}

// ------------------------------------------------------------------------- what the node scripts build on a shell

// What stops the work on one node: a command that failed there, or a server that did not come up.
export class NodeRefused extends Error {}

// How often a freshly restarted server is asked again whether it answers, until it does or its process has ended.
const upPollMs = 1_000;
// What one command carries of a large file to a node; a hub node takes a transfer this size whole.
const sliceBytes = 256 * 1024 * 1024;
// The longest one command waits on the node for a build, which downloads torch and a model's packages, to end.
const buildWaitSeconds = 30;

// One command on the node, which has to succeed; what it printed is passed through.
export async function mustRun(shell: NodeShell, command: string, input?: string): Promise<string> {
  let ran;

  try {
    ran = await shell.run(command, input);
  } catch (error) {
    throw new NodeRefused(error instanceof NodeShellError ? error.message : String(error));
  }

  if (ran.code !== 0) {
    throw new NodeRefused(`the node refused: ${command.split("\n")[0]}\n${ran.stderr.trim().slice(-2_000)}`);
  }

  return ran.stdout;
}

export async function digestOf(path: string): Promise<string> {
  const hash = createHash("sha256");

  for await (const chunk of Bun.file(path).stream()) {
    hash.update(chunk);
  }

  return hash.digest("hex");
}

// A file of this machine carried into `folder`, an absolute path on the node, under `name`: sent a slice a command,
// joined apart and checked by its digest before it takes the name.
export async function carryFile(shell: NodeShell, source: string, folder: string, name: string, sha256: string): Promise<void> {
  const file = Bun.file(source);
  const apart = `${shellWord(folder)}/.incoming`;
  const word = shellWord(name);

  await mustRun(shell, `mkdir -p ${apart}`);

  for (let at = 0; at < Math.max(1, Math.ceil(file.size / sliceBytes)); at++) {
    const bytes = new Uint8Array(await file.slice(at * sliceBytes, Math.min(file.size, (at + 1) * sliceBytes)).arrayBuffer());

    try {
      await shell.put(`${folder}/.incoming/${name}.${String(at).padStart(4, "0")}`, bytes);
    } catch (error) {
      throw new NodeRefused(error instanceof Error ? error.message : String(error));
    }
  }

  const joined = (await mustRun(shell, [
    `cd ${apart}`,
    `cat ${word}.[0-9][0-9][0-9][0-9] > ${word}`,
    `rm -f ${word}.[0-9][0-9][0-9][0-9]`,
    `sha256sum ${word} | cut -c1-64`,
  ].join(" && "))).trim();

  if (joined !== sha256) {
    await mustRun(shell, `rm -f ${apart}/${word}`);
    throw new NodeRefused(`${name} arrived with another digest than it left with`);
  }

  await mustRun(shell, `mv ${apart}/${word} ${shellWord(folder)}/${word}`);
}

// Building takes longer than a hub node lets one command run, so `steps` run apart on the node, in `place` under the
// account's home, their output in `<name>.log` and their exit in `<name>.code`. The build holds `<name>.lock` from
// before this returns until it has written its exit, so a lock let go with no exit written is the build gone without
// one; a second build waits on the lock for the first to end.
export async function startBuild(shell: NodeShell, place: string, name: string, steps: string): Promise<void> {
  const apart = shellWord(`${steps}; echo $? > ${name}.code`);

  await mustRun(shell, `mkdir -p ~/${place} && cd ~/${place} && exec 9> ${name}.lock && flock 9 && rm -f ${name}.code && (setsid sh -c ${apart} > ${name}.log 2>&1 < /dev/null &) && exec 9>&-`);
}

// The build started as `name` waited for to its exit, which has to be 0; the end of its log is passed through. Each
// command waits on the node for the build's lock, so it answers as the build ends.
export async function awaitBuild(shell: NodeShell, place: string, name: string): Promise<void> {
  for (;;) {
    const done = (await mustRun(shell, `cd ~/${place} && { flock -w ${buildWaitSeconds} -s ${name}.lock true 2>/dev/null; free=$?; if [ -f ${name}.code ]; then cat ${name}.code; elif [ $free = 0 ]; then echo gone; fi; }`)).trim();

    if (done === "gone") {
      throw new NodeRefused(`building ended without writing its exit; ~/${place}/${name}.log on the node says how far it got`);
    }

    if (done !== "") {
      console.log(await mustRun(shell, `tail -n 15 ~/${place}/${name}.log`));

      if (done !== "0") {
        throw new NodeRefused(`building ended with ${done}`);
      }

      return;
    }
  }
}

// A freshly restarted server asked with `ask` until it answers, however long that takes; only the server's process
// ending ends the wait: its unit failed or stopped, or restarting it after a crash.
export async function untilAnswers<T>(shell: NodeShell, unit: string, ask: () => Promise<T>): Promise<T> {
  let restarts: string | null = null;

  for (;;) {
    try {
      return await ask();
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      const shown = await mustRun(shell, `systemctl --user show -p ActiveState -p SubState -p NRestarts ${unit} || true`);
      const state = new Map(shown.split("\n").filter((line) => line.includes("=")).map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1).trim()]));
      const active = state.get("ActiveState") ?? "";
      const crashed = state.get("SubState") === "auto-restart" || (restarts !== null && state.get("NRestarts") !== restarts);

      if (active === "failed" || active === "inactive" || crashed) {
        throw new NodeRefused(`the server's unit is ${crashed ? "restarting it after it ended" : active} and the server did not answer: ${why}`);
      }

      restarts ??= state.get("NRestarts") ?? null;
    }

    await Bun.sleep(upPollMs);
  }
}
