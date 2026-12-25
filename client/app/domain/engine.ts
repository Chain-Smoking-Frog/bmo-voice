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

// The answer that the events after the place asked for are no longer kept.
const GONE = 410;

function placeOf(after: string): string {
  return after === "" ? "" : `&after=${encodeURIComponent(after)}`;
}

// The status the engine refuses the events after a place with, which a stream's own failure does not tell; none where
// it answers them or does not answer at all. Asked as a page, since a stream's answer never ends.
async function refusalAt(after: string): Promise<number | null> {
  try {
    await $fetch(relayAddress(SERVICE, `/events?limit=1${placeOf(after)}`), { headers: { accept: "application/json" } });

    return null;
  } catch (error) {
    return (error as { statusCode?: number }).statusCode ?? null;
  }
}

/** Follows the engine's briefing events until the returned stop is called. A stream the browser gives up on, as while
 * the engine restarts, is opened afresh after the last event read, or from what is new where the engine no longer keeps
 * what came after that; one this reader is refused is not asked again. */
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
    const refusal = await refusalAt(after);

    if (stopped || (refusal !== null && NOT_THEIRS.includes(refusal))) return;
    if (refusal === GONE) after = "";

    reopening = setTimeout(open, waited);
    waited = Math.min(waited * 2, REOPEN_CAP_MS);
  }

  function open(): void {
    const stream = new EventSource(relayAddress(SERVICE, `/events?kinds=${KINDS.join(",")}${placeOf(after)}`));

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
