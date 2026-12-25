// The voice engine as the bundle reaches it through the console's relay: its briefing events, its sounds and the
// console's own routes a talk's line asks.

import { relayAddress } from "bmo-ui/app/domain/relay";

export const SERVICE = "voice";

/** A briefing's line is numbered past what a number holds exactly in some chats, so it is read as text. */
export type ExactMessageId = string;

/** A briefing as the engine's events carry it. */
export interface EngineBriefing {
  id: number;
  chatId: number;
  messageId: ExactMessageId | null;
  kind: "summary" | "full" | "speech";
  title: string | null;
  state: string;
  plays: boolean;
  synthesisId: number | null;
  soundAt?: number | null;
  finishedAt: number | null;
}

export interface EngineEvent {
  kind: string;
  at: number;
  data: unknown;
}

const KINDS = ["briefing.sounding", "briefing.ended", "briefings.stopped"] as const;

/** An event as its JSON text says it, a line's number kept as written. */
export function eventOf(text: string): EngineEvent | null {
  try {
    return JSON.parse(text, ((key: string, value: unknown, context?: { source?: string }) => (key === "messageId" && typeof value === "number" ? (context?.source ?? String(value)) : value)) as (key: string, value: unknown) => unknown) as EngineEvent;
  } catch {
    return null;
  }
}

// How long a refused stream waits before it is opened afresh, and the ceiling that wait grows to.
const REOPEN_MS = 3_000;
const REOPEN_CAP_MS = 30_000;

// The answers that say this reader has no such stream: asking again would ask for ever.
const NOT_THEIRS: readonly number[] = [401, 403, 404];

async function refusedForGood(): Promise<boolean> {
  try {
    await $fetch(relayAddress(SERVICE, "/events?limit=1"));

    return false;
  } catch (error) {
    return NOT_THEIRS.includes((error as { statusCode?: number }).statusCode ?? 0);
  }
}

/** Follows the engine's briefing events until the returned stop is called. A stream the browser gives up on, as while
 * the engine restarts, is opened afresh after the last event read; one this reader is refused is not asked again. */
export function followEngine(hear: (event: EngineEvent) => void): () => void {
  let source: EventSource | null = null;
  let reopening: ReturnType<typeof setTimeout> | null = null;
  let waited = REOPEN_MS;
  let after = "";
  let stopped = false;

  const heard = (message: MessageEvent<string>): void => {
    after = message.lastEventId;

    const event = eventOf(message.data);

    if (event !== null) hear(event);
  };

  async function gaveUp(): Promise<void> {
    if ((await refusedForGood()) || stopped) return;

    reopening = setTimeout(open, waited);
    waited = Math.min(waited * 2, REOPEN_CAP_MS);
  }

  function open(): void {
    const from = after === "" ? "" : `&after=${encodeURIComponent(after)}`;
    const stream = new EventSource(relayAddress(SERVICE, `/events?kinds=${KINDS.join(",")}${from}`));

    for (const kind of KINDS) stream.addEventListener(kind, heard);

    stream.onopen = () => {
      waited = REOPEN_MS;
    };
    stream.onerror = () => {
      if (stream.readyState === EventSource.CLOSED && !stopped) void gaveUp();
    };
    source = stream;
  }

  open();

  return () => {
    stopped = true;
    source?.close();

    if (reopening !== null) clearTimeout(reopening);
  };
}

export function soundAddress(id: number): string {
  return relayAddress(SERVICE, `/briefings/${id}/sound`);
}

/** An address of the console's own API. */
export function consoleAddress(path: string): string {
  return `${useRuntimeConfig().app.baseURL.replace(/\/$/, "")}${path}`;
}
