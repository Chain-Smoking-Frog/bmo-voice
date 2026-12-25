import { TAP_FFT, tapOf } from "bmo-ui/app/domain/sound-tap";
import { useIsland } from "bmo-ui/app/domain/island";
import { playAlone } from "bmo-ui/app/domain/player";

import { followBriefingMute, useBriefingMute } from "./briefing-mute";
import { consoleAddress, followEngine, soundAddress } from "./engine";
import { oneVoice } from "./one-voice";
import { followPageSound, pagePlayers, pageSoundPlaying } from "./page-sound";

import type { Playing } from "bmo-ui/app/domain/player";
import type { Tap } from "bmo-ui/app/domain/sound-tap";
import type { Translate } from "bmo-ui/shared/wording";
import type { Ref } from "vue";
import type { EngineBriefing, EngineEvent, ExactMessageId } from "./engine";
import type { LeftWaiting, Page } from "./one-voice";

export type LiveVoicePhase = "playing" | "paused" | "ended";

// How long after its first sound, or its end where none is told, a briefing the tab hears of late still comes to the
// player; one older is left to its line, so a stream handing back what it kept does not queue the day's briefings.
export const BRIEFING_SHOWN_MS = 30 * 60_000;

// A voice briefing heard on the voice engine's stream and played in the console (docs/briefing-player.md): a summary
// or a spoken line that is to play by itself. It stands as a small player of its own while it plays, one tab of the
// browser plays it, and stop-listening ends it and every one waiting behind it here. A line of the account's live talk
// plays with no player. The engine stopping a room's briefings, or every room's, silences that room's here as well.

export interface HeardBriefing {
  id: number;
  chatId: number;
  // The line it speaks, none while it awaits one.
  messageId: ExactMessageId | null;
  // When its sound began to stand or, for one told only at its end, when it ended, in epoch milliseconds.
  at: number;
  // The title the engine gave it, none where it gave none.
  title: string | null;
  // Whether it is a line the agent speaks, which is a talk's line while the account holds the room's live talk.
  speech: boolean;
  // Whether it was told by its first sound, before its end: an engine starting again cuts that sound off and speaks the
  // briefing anew.
  sounding?: boolean;
}

/** A briefing that plays by itself, as the engine says its first sound stands or that it ended done: any but a full
 * reading whose `plays` holds. The one told sounding plays from its first sound; its end afterwards is the same
 * briefing. */
export function briefingOfEvent(event: EngineEvent): HeardBriefing | null {
  const sounding = event.kind === "briefing.sounding";

  if (!sounding && event.kind !== "briefing.ended") return null;

  const voice = event.data as EngineBriefing;

  if (voice.kind === "full" || !voice.plays || voice.synthesisId === null || voice.state !== (sounding ? "speaking" : "done")) return null;

  const at = voice.soundAt ?? (sounding ? null : voice.finishedAt) ?? event.at;

  return { id: voice.id, chatId: voice.chatId, messageId: voice.messageId, at, title: voice.title, speech: voice.kind === "speech", sounding };
}

// How a briefing ended: `done` with its whole sound, anything else with none.
export interface BriefingEnd {
  id: number;
  state: string;
}

/** The end of a briefing the engine told, whatever it came to. */
export function briefingEndOfEvent(event: EngineEvent): BriefingEnd | null {
  if (event.kind !== "briefing.ended") return null;

  const { id, state } = event.data as EngineBriefing;

  return { id, state };
}

// The engine's stop of a room's briefings, or of every room's where `chatId` is null, at the engine's own moment.
export interface BriefingStop {
  chatId: number | null;
  at: number;
}

/** The stop the engine told, as the player falls silent on it. */
export function briefingStopOfEvent(event: EngineEvent): BriefingStop | null {
  return event.kind === "briefings.stopped" ? { chatId: (event.data as { chatId: number | null }).chatId, at: event.at } : null;
}

/** Whether a briefing's `at` is too long ago for it to come to the player by itself with a sound. */
export function isOld(heard: HeardBriefing, now: number): boolean {
  return now - heard.at > BRIEFING_SHOWN_MS;
}

// The key a briefing is known by, so the same briefing heard twice is one.
export function briefingKey(id: number): string {
  return `briefing:${id}`;
}

// Where a briefing's sound stands. Loading is the moment before the browser has said anything; waiting is one that
// plays by itself once the browser's turn comes to it;
// blocked is a browser that refused to start a sound nobody pressed for, which waits for a press.
export type BriefingPhase = "loading" | "playing" | "waiting" | "paused" | "blocked";

// The briefing the player stands for while it plays: the sound itself, its title, how far it has played, and its
// presses.
export interface BriefingShown {
  key: string;
  // Where pressing the visualiser goes: the line it speaks, in its room.
  to: string;
  title: string | null;
  phase: BriefingPhase;
  // Starting or carrying on the sound, pausing it, and stop-listening, which ends it and every one waiting behind it.
  play: () => void;
  pause: () => void;
  stop: () => void;
  // How far the sound has played this moment and how long it is, in seconds; null while its length is not known.
  position: () => { at: number; length: number } | null;
  // The sound's spectrum this moment, written into the array; false where the browser gives none.
  levels: (into: Uint8Array<ArrayBuffer>) => boolean;
  // Whether the sound is heard, which one played without a sound on a device that muted the briefings is not.
  heard: () => boolean;
}

export const BRIEFING_STATE = "bmo-briefing";

/** Whether a live talk is on, over which no briefing sounds by itself. */
export function liveTalkingState(): Ref<boolean> {
  return useState("bmo-live-talking", () => false);
}

export function briefingState(): Ref<BriefingShown | null> {
  return useState<BriefingShown | null>(BRIEFING_STATE, () => null);
}

/** The keys of what waits behind the briefing standing in the player, in the order it will play. */
export function briefingQueueState(): Ref<string[]> {
  return useState<string[]>("bmo-briefing-queue", () => []);
}

// How many bars the visualiser stands, and which bins of the tapped spectrum each one reads: a
// voice lives in the first twenty or so, and each bar takes a band of them, wider as they climb, the
// way an ear hears pitch.
export const BRIEFING_FFT = TAP_FFT;
const BAR_BANDS: Array<[number, number]> = [
  [1, 3],
  [3, 5],
  [5, 8],
  [8, 12],
  [12, 20]
];

export const BRIEFING_BARS = BAR_BANDS.length;

// Each bar's height, from nought to one, out of the spectrum the sound gave.
export function barsOf(bins: Uint8Array): number[] {
  return BAR_BANDS.map(([from, to]) => {
    let sum = 0;

    for (let bin = from; bin < to; bin += 1) {
      sum += bins[bin] ?? 0;
    }

    return sum / (to - from) / 255;
  });
}

// The bars moving on their own, for a sound whose spectrum the browser does not give: each sways at
// a pace of its own, so the row reads as a voice rather than a wave passing along it.
export function swayingBars(seconds: number): number[] {
  return Array.from({ length: BRIEFING_BARS }, (_, bar) => {
    const pace = 5 + bar * 1.7;

    return 0.45 + 0.3 * Math.sin(seconds * pace + bar * 1.3) + 0.15 * Math.sin(seconds * pace * 2.3 + bar);
  });
}

// How much larger the whole player stands at the loudest the bars can read, and the size it stands
// at for one row of bars. It follows the square of their mean: a voice reads loud on every bar at
// once, so the mean moves little between syllables, and the square is what makes those moves show,
// while a pause still brings it back to its own size.
export const BRIEFING_SWELL = 0.1;

export function swellOf(bars: number[]): number {
  if (bars.length === 0) {
    return 1;
  }

  const loudness = bars.reduce((sum, bar) => sum + Math.min(1, Math.max(0, bar)), 0) / bars.length;

  return 1 + BRIEFING_SWELL * loudness * loudness;
}

// What a sound tells the desk as it goes.
export interface SoundHandlers {
  playing: () => void;
  // A pause that came before the end, the reader's or another player's; the pause a sound makes as it ends is none.
  paused: () => void;
  // It was asked to play and waits for another tab's voice instead; the desk's `resume` plays it.
  waits: () => void;
  // Another tab's voice kept it waiting for longer than the breath between two briefings.
  delayed?: () => void;
  // It gave the browser's turn up, as it stood still or its page froze, and asks for it again by itself.
  gaveWay: () => void;
  // It played on, or, where `played` is false, more of its data came.
  moved?: (played: boolean) => void;
  // Enough of its data has come to play.
  ready?: () => void;
  // It had begun and stands paused as its page runs again after a freeze, which no pause tells.
  thawed?: () => void;
  ended: () => void;
  failed: () => void;
}

// The sound a briefing plays through: an element of the page in a browser, a stand-in in a test.
export interface BriefingSound extends Playing {
  // Whether it plays without a sound, as it does on a device that muted the briefings; a silent sound is no player of
  // the page's, so no other player starting pauses it.
  muted: boolean;
  // Whether the browser says enough of its data stands to play on.
  readonly ready: boolean;
  // Whether it stands at its end with no more of its data to come, where playing it starts it over.
  readonly atEnd: boolean;
  play: () => Promise<void>;
  release: () => void;
  levels: (into: Uint8Array<ArrayBuffer>) => boolean;
  position: () => { at: number; length: number } | null;
}

// What the tabs of one browser say to each other to agree which of them plays. Every tab hears the
// same briefing on its own stream at nearly the same moment, so each says it would play it and
// waits a moment; the one every tab ranks first plays and says it has, and the rest stand down.
// A tab that closes or freezes says it is gone, which takes back every claim it made.
export type ClaimWord =
  | { kind: "claim"; key: string; tab: string; rank: number; tabRank: number }
  | { kind: "taken"; key: string; tab: string }
  | { kind: "gone"; tab: string };

export interface Claim {
  tab: string;
  // Lower plays first: the tab that talks, then the one being looked at, then one merely shown, then one hidden. For
  // what another tab offers, the tab that talks comes last.
  rank: number;
  // The rank of the tab by itself, whatever plays or has stopped there.
  tabRank: number;
}

// The rank of a tab nobody sees.
const HIDDEN_RANK = 2;

// The rank of a tab that has a briefing of the same room already, before the tab being looked at and, for a new one,
// behind the one that talks, so a room's briefings stand in one tab and keep their order.
const SAME_ROOM_RANK = -0.5;

// How far a tab whose briefing has stopped falls back: behind every tab that could play the next one.
const STOPPED_BEHIND = 3;

// How far a hidden tab that never sounded falls back, whose sound a browser may hold until it is seen: behind those.
const UNSOUNDED_BEHIND = 6;

// How far a frozen tab falls back: behind every other.
const FROZEN_BEHIND = 12;

// How far a tab in a live talk falls back for a briefing another tab hands over, which it could only keep paused:
// behind even a frozen one.
const TALKING_BEHIND = 24;

export interface ClaimChannel {
  post: (word: ClaimWord) => void;
  close: () => void;
}

// How long a tab waits for the others' claims before it decides.
export const CLAIM_MS = 300;

// How long a tab leaves what it offered to the tab that won it without hearing that it was taken: longer than the
// second a browser slows a hidden tab's waits to.
export const TAKEN_MS = 2_000;

// How many briefings' early claims a tab keeps.
const EARLY_KEPT = 8;

// The breath between one briefing ending and the next one waiting behind it starting.
export const BRIEFING_PAUSE_MS = 600;

// How long a line of a live talk waits for another tab's voice before it is dropped: it is heard on the device that
// talks already, and said much later here it would only confuse.
export const TALK_WAIT_MS = 3_000;

// How long a line of a live talk that gave its turn up may stay away before it is dropped, so the tab's next line plays.
export const TALK_AWAY_MS = 15_000;

// How long a briefing played to its end stays in the player before it goes (docs/web.md, 「Messages」, the briefing's
// player).
export const BRIEFING_SETTLE_MS = 1_500;

// The tab every tab ranks first, decided the same way in each of them.
export function claimWinner(claims: Pick<Claim, "tab" | "rank">[]): string | null {
  const [first] = [...claims].sort((one, two) => one.rank - two.rank || (one.tab < two.tab ? -1 : one.tab > two.tab ? 1 : 0));

  return first?.tab ?? null;
}

export function claimWordOf(data: unknown): ClaimWord | null {
  if (typeof data !== "object" || data === null) {
    return null;
  }

  const said = data as Record<string, unknown>;

  if (typeof said.tab !== "string") return null;

  if (said.kind === "gone") return { kind: "gone", tab: said.tab };

  if (typeof said.key !== "string") return null;

  if (said.kind === "taken") {
    return { kind: "taken", key: said.key, tab: said.tab };
  }

  if (said.kind !== "claim" || typeof said.rank !== "number") return null;

  // A tab still on an older page tells its one rank alone.
  const tabRank = typeof said.tabRank === "number" ? said.tabRank : said.rank;

  return { kind: "claim", key: said.key, tab: said.tab, rank: said.rank, tabRank };
}

// The briefings this browser has already played or seen stopped, which a stream opening again
// hands back and which are not played twice. It is shared by the browser's tabs.
export interface HeardLog {
  has: (key: string) => boolean;
  add: (key: string, at: number) => void;
}

// How long the log keeps a briefing: a tab frozen over a weekend or a short trip still finds what the others played.
export const HEARD_KEPT_MS = 7 * 24 * 60 * 60_000;

// How many it keeps, the newest.
export const HEARD_KEPT = 2_000;

// The log as it is kept, read back without what is too old or too many.
export function keptHeard(raw: string | null, now: number): Record<string, number> {
  let read: unknown;

  try {
    read = raw === null ? {} : JSON.parse(raw);
  } catch {
    read = {};
  }

  if (typeof read !== "object" || read === null) return {};

  const kept = Object.entries(read).filter((entry): entry is [string, number] => typeof entry[1] === "number" && now - entry[1] <= HEARD_KEPT_MS);

  return Object.fromEntries(kept.sort(([, one], [, two]) => two - one).slice(0, HEARD_KEPT));
}

export interface OtherTabs {
  // Offers them briefings nobody has heard, for which every tab claims anew; answers the offer's own name. Where this
  // tab `stays`, the others leave the old ones to it.
  offer: (left: HeardBriefing[], stays: boolean) => string;
  // Tells them that this tab can play what a stopped one still has waiting.
  free: () => void;
  // When this tab began to wait for the browser's turn; none while it does not.
  askedAt: () => number | null;
}

export interface DeskDeps {
  t: Translate;
  // The player's state: what stands while a briefing plays, and nothing otherwise.
  shown: { read: () => BriefingShown | null; write: (shown: BriefingShown | null) => void };
  // Told the keys of what waits behind it, each time they change.
  queued?: (keys: string[]) => void;
  sound: (src: string, handlers: SoundHandlers) => BriefingSound;
  src: (id: number) => string;
  // The screen's own players, which a briefing starting pauses.
  players: () => Iterable<Playing>;
  // Whether the page itself is playing a sound of its own, which a briefing that comes by itself waits behind.
  pagePlaying: () => boolean;
  // Whether this device's briefings are muted, which holds one that comes by itself until a press.
  muted: () => boolean;
  // Whether a live talk is on in this tab, during which one that comes by itself plays without a sound.
  talking?: () => boolean;
  // Whether the account holds the room's live talk, on any of its devices; it answers false rather than failing.
  talkHeld: (chatId: number) => Promise<boolean>;
  // How a talk's line stands on this device, told to the account's other tabs.
  sounds: (chatId: number, briefingId: number, phase: LiveVoicePhase) => void;
  channel: (hear: (word: ClaimWord) => void) => ClaimChannel | null;
  log: HeardLog;
  // The browser's other tabs, where the tabs take turns; none where each plays its own.
  others?: OtherTabs;
  tab: string;
  rank: () => number;
  now: () => number;
  wait: (ms: number) => Promise<void>;
  failed: (error: unknown, fallback: string) => void;
}

// The trial voice the console's settings play: its key, which no briefing can have.
export const BRIEFING_TRIAL_KEY = "trial";

// The console's ask to play its trial voice: the sound's address and where a press on the player leads.
interface TrialAsk {
  src: string;
  to: string;
}

// One sound the desk plays through the player: where it comes from and where a press on the player leads while it
// plays. A briefing comes to the player and starts by itself, unless the page's own sound or the browser holds it;
// the trial voice is asked for at a press.
interface Playable {
  key: string;
  // The room it is a briefing of; none for the trial voice, which no stop reaches.
  chatId: number | null;
  src: string;
  to: string;
  title: string | null;
  // The briefing's id where it is a talk's line, which plays with no player; null otherwise.
  talkLine: number | null;
  // When it came to this tab.
  cameAt: number;
  // The briefing as it was heard; none for the trial voice.
  heard: HeardBriefing | null;
}

interface Current {
  playable: Playable;
  sound: BriefingSound;
  over: boolean;
  // Whether its sound has started, heard or silent.
  begun: boolean;
  // Whether its sound told its end, after which nothing cuts it off.
  played: boolean;
  // Whether it waits for the page's own sound or another tab's voice to stop before it starts.
  held: boolean;
  // Whether it will not go on by itself: it was paused, refused or cut off.
  stopped: boolean;
  // Whether what waited behind it as it stopped has been offered to the other tabs.
  offered: boolean;
  // Whether it has stopped once, after which its room is no longer this tab's for its sake: the room's next ones may
  // stand in another tab by then.
  roomLeft: boolean;
  byItself: boolean;
  // Whether it was pressed to play and has given no sound since.
  pressed: boolean;
  // When a talk's line gave the browser's turn up; none once it has asked for it again.
  awayAt: number | null;
  // What was last told of a talk's line, none while it has not been heard.
  told: LiveVoicePhase | null;
}

interface Waiting {
  playable: Playable;
  // Whether it came by itself, or was asked for at a press. One asked for at a press is never held.
  byItself: boolean;
}

interface Pending {
  claims: Claim[];
  yielded: boolean;
  // Whether this tab took its claim back, so the claims it holds decide nothing.
  withdrawn: boolean;
  // The tab that won what this one offered, and what to call as it takes it or goes; none while this tab waits for no
  // such word.
  winner: { tab: string; answered: () => void } | null;
}

// A browser that would not start a sound nobody pressed for. Any other refusal is a failure.
function refusedUnasked(error: unknown): boolean {
  return (error as { name?: unknown } | null)?.name === "NotAllowedError";
}

// A play the page itself cut short — a pause arriving before the sound had started — which is a
// pause rather than a failure.
function cutShort(error: unknown): boolean {
  return (error as { name?: unknown } | null)?.name === "AbortError";
}

// What plays the briefings of one tab. One plays at a time: a new one waits behind the one playing
// and plays once it has ended, after a short pause (docs/briefing-player.md).
export class BriefingDesk {
  private current: Current | null = null;
  // What this tab took while another was playing in the order it came.
  private waiting: Waiting[] = [];
  private readonly pending = new Map<string, Pending>();
  // Claims another tab made before this one heard the briefing itself. The tabs hear it moments
  // apart, and a claim dropped for arriving first would leave this tab deciding on its own claim
  // alone while the other decided on both.
  private readonly early = new Map<string, Claim[]>();
  private readonly channel: ClaimChannel | null;
  // The latest stop of every room's briefings, and of each room's, by the engine's moment: a briefing whose `at` is
  // at or before the stop covering its room never comes to the player, however old another tab offers it.
  private everyRoomStoppedAt = Number.NEGATIVE_INFINITY;
  private readonly roomStoppedAt = new Map<number, number>();
  // The latest answer of whether a talk is held, which the next one comes after.
  private heldAnswered: Promise<boolean> = Promise.resolve(false);
  // What this tab is offering the others, out of its queue until the tabs agree who has it.
  private offering: HeardBriefing[] = [];
  // The briefings that stand paused here until they are pressed, by key, behind everything else: the old ones another tab
  // left, the owed ones a live talk would have silenced, and the cut ones until their end is told.
  private readonly shelved = new Set<string>();
  // What may come later here, by key, than it would have: what waited for another tab's voice, was handed over by another
  // tab or would have been another's with the tabs ranked by themselves, what stood here, was offered from here or was
  // being claimed through a freeze, and what stood or came behind such a one. A live talk silences no briefing of these
  // that has not begun.
  private readonly late = new Set<string>();
  // The briefings another tab handed over, a freeze stopped or a live talk left paused, by key, until a press plays them:
  // one whose sound fails stays for that press.
  private readonly owed = new Set<string>();
  // The briefings whose sound was cut off here before their end was told, by key, until it is: whether each plays by
  // itself then, which one that was paused does not.
  private readonly cut = new Map<string, boolean>();
  // The ends the engine told, by key: whether the briefing has its whole sound.
  private readonly ends = new Map<string, boolean>();
  // What this tab was given to play, by its key and by the name it was claimed under, and what the other tabs said they
  // took, which holds where the browser's log keeps nothing.
  private readonly taken = new Set<string>();
  // Whether the browser runs nothing of the page until it thaws.
  private frozen = false;
  // Whether a sound of this tab has been heard.
  private sounded = false;
  private closed = false;
  // How often listening was stopped here, so what was offered before a stop does not come back after it.
  private stops = 0;

  constructor(private readonly deps: DeskDeps) {
    this.channel = deps.channel((word) => this.word(word));
  }

  // The key of the briefing this tab is playing, if any.
  playing(): string | null {
    return this.current?.playable.key ?? null;
  }

  // Whether a new briefing would be heard here at once: nothing stands, or a shelved one nobody pressed, which makes way,
  // and no live talk is on, which would silence it.
  isFree(): boolean {
    return !this.inTalk() && (this.current === null || this.shelved.has(this.current.playable.key));
  }

  // `offer` names the offer another tab made it in, none for one the stream told.
  async hear(heard: HeardBriefing, offer: string | null = null): Promise<void> {
    const lastInLine = this.lastInLine();
    const playable = await this.win(heard, offer, offer !== null);

    if (playable === null) return;

    if (offer !== null) {
      this.owe(playable);
      // Kept paused here before, it may have been to another tab since.
      this.shelved.delete(playable.key);
      this.cut.delete(playable.key);

      if (isOld(heard, this.deps.now())) {
        // A talk's line has no player to stand in.
        if (playable.talkLine !== null) return;

        this.shelved.add(playable.key);
      }
    }

    this.line(playable, true);

    // The briefing playing here stopped while the tabs agreed, so this one is for another tab as well.
    if (!lastInLine) this.offerAgain();
  }

  // The briefing, where the tabs agree that this one plays it. One offered by a tab is in the browser's log by that
  // tab's word and may have waited there long, so the log is asked for the offer instead.
  // `handed` tells another tab's offer from this tab's own.
  private async win(heard: HeardBriefing, offer: string | null, handed: boolean): Promise<Playable | null> {
    const key = briefingKey(heard.id);
    const claimed = offer === null ? key : `${key}@${offer}`;
    const spent = (): boolean => this.taken.has(claimed) || this.deps.log.has(claimed);

    // One whose `at` is long before the tab heard of it — handed back by a stream opening again — is left to its line.
    if (offer === null && isOld(heard, this.deps.now())) return null;

    if (this.stopped(heard) || spent() || this.current?.playable.key === key || this.pending.has(claimed) || this.waiting.some((one) => one.playable.key === key)) {
      return null;
    }

    // Asked beside the claim, so a line of a talk waits no longer than it has to. Any other waits for the lines asked
    // about before it, so it does not come ahead of them.
    const held = heard.speech ? this.askHeld(heard.chatId) : this.heldAnswered;

    const claims = await this.claim(claimed, heard.chatId, handed, offer !== null && !handed);

    // A stop that came while the tabs agreed which of them plays it reaches it too.
    if (claims === null || spent() || this.stopped(heard)) {
      return null;
    }

    // Ranked by themselves, another tab would have had it. What this tab offered was here already.
    if (offer === null && claimWinner(claims.map(({ tab, tabRank }) => ({ tab, rank: tabRank }))) !== this.deps.tab) this.late.add(key);

    this.taken.add(key).add(claimed);
    this.deps.log.add(claimed, this.deps.now());
    this.channel?.post({ kind: "taken", key: claimed, tab: this.deps.tab });

    const talkLine = (await held) && heard.speech;

    // The tab may have closed, or the briefing been stopped, while the talk was asked about. The tab that talks plays
    // its talk's lines itself; one taken here is not played again after the talk.
    if (this.closed || this.stopped(heard) || (talkLine && this.inTalk())) return null;

    return {
      key,
      chatId: heard.chatId,
      src: this.deps.src(heard.id),
      to: heard.messageId === null ? `/rooms/${heard.chatId}` : `/rooms/${heard.chatId}?at=${heard.messageId}`,
      title: heard.title,
      talkLine: talkLine ? heard.id : null,
      cameAt: this.deps.now(),
      heard
    };
  }

  // The trial voice, brought to the same player at a press (docs/web.md, 「Settings」, the voice briefing section),
  // where it plays as a briefing does: no other tab claims it or hears of it, nothing keeps it, and it stands once
  // however often it is pressed while it stands or waits.
  trial(src: string, to: string): void {
    if (this.current?.playable.key === BRIEFING_TRIAL_KEY || this.waiting.some((one) => one.playable.key === BRIEFING_TRIAL_KEY)) return;

    // Every press asks under this one key, so what delayed the last says nothing of this one.
    this.late.delete(BRIEFING_TRIAL_KEY);

    this.line({ key: BRIEFING_TRIAL_KEY, chatId: null, src, to, title: null, talkLine: null, cameAt: this.deps.now(), heard: null }, false);
  }

  // Takes the trial voice out from among those waiting, and nothing else.
  dropTrial(): void {
    this.queue(this.waiting.filter((one) => one.playable.key !== BRIEFING_TRIAL_KEY));
  }

  private queue(waiting: Waiting[]): void {
    for (const { playable } of waiting) this.keepFromTalk(playable);

    const shelved = (one: Waiting): boolean => this.shelved.has(one.playable.key);

    this.waiting = [...waiting.filter((one) => !shelved(one)), ...waiting.filter(shelved)];
    this.deps.queued?.(this.queued());
  }

  // The engine stopped a room's briefings, or every room's (docs/briefing-player.md, 「A stop」): the one
  // of that room standing in the player ends, those of it waiting go, and none of it whose `at` is at or before the
  // stop comes afterwards. One that began to sound after the stop, which a stream opening again may tell late, is left
  // alone. What else waits plays on after the breath it would have taken anyway.
  silence(stop: BriefingStop): void {
    if (stop.chatId === null) {
      this.everyRoomStoppedAt = Math.max(this.everyRoomStoppedAt, stop.at);
    } else {
      this.roomStoppedAt.set(stop.chatId, Math.max(this.roomStoppedAt.get(stop.chatId) ?? Number.NEGATIVE_INFINITY, stop.at));
    }

    const reaches = ({ heard }: Playable): boolean => heard !== null && this.stopped(heard);

    this.queue(this.waiting.filter((one) => !reaches(one.playable)));

    if (this.current !== null && reaches(this.current.playable)) {
      this.finish(this.current.playable.key);
    }
  }

  // The engine told a briefing's end. One cut off here plays from its whole sound, or stays paused where it was paused
  // before, a live talk would silence it or it has grown old meanwhile; one that has no sound goes.
  ended({ id, state }: BriefingEnd): void {
    const key = briefingKey(id);
    const whole = state === "done";

    this.ends.set(key, whole);

    const goesOn = this.cut.get(key);

    if (goesOn === undefined) return;

    this.cut.delete(key);

    const standing = this.standing().find(({ playable }) => playable.key === key);

    if (whole) {
      this.playWhole(key, standing?.playable.heard ?? this.offering.find((heard) => heard.id === id) ?? null, goesOn);

      return;
    }

    this.shelved.delete(key);
    if (standing === undefined) return;

    this.queue(this.waiting.filter((one) => one !== standing));
    this.finish(key);
    if (state === "failed") this.tellFailed(null);
  }

  private playWhole(key: string, heard: HeardBriefing | null, goesOn: boolean): void {
    // Pressed meanwhile, it plays as its turn comes.
    if (heard === null || !this.shelved.has(key)) return;

    if (!goesOn || this.inTalk() || isOld(heard, this.deps.now())) {
      this.owed.add(key);

      return;
    }

    this.shelved.delete(key);

    if (this.current?.playable.key === key) {
      this.startOver(this.current);
    } else {
      this.queue(this.waiting);
      this.makeWay();
    }
  }

  // Its sound made anew, from its start; a failure of this one is no cut.
  private startOver(current: Current): void {
    const { playable, byItself } = current;

    this.putAway(current);
    this.start({ ...playable, heard: playable.heard && { ...playable.heard, sounding: false } }, byItself);
  }

  // Answered in the order asked, so a later line's quicker answer never puts it ahead of an earlier one.
  private askHeld(chatId: number): Promise<boolean> {
    const asked = this.deps.talkHeld(chatId);

    return (this.heldAnswered = this.heldAnswered.then(() => asked));
  }

  // Whether a stop of its room or of every room came at or after its `at`.
  private stopped(heard: HeardBriefing): boolean {
    return heard.at <= Math.max(this.everyRoomStoppedAt, this.roomStoppedAt.get(heard.chatId) ?? Number.NEGATIVE_INFINITY);
  }

  // Played now, or behind the one playing, those already waiting and those that may come back from an offer.
  private line(playable: Playable, byItself: boolean): void {
    if (playable.talkLine !== null) void this.dropLate(playable);
    if (!this.inTalk() && this.behindLate()) this.late.add(playable.key);

    if (this.current !== null || this.waiting.length > 0 || this.offering.length > 0) {
      this.queue([...this.waiting, { playable, byItself }]);
      this.makeWay();

      return;
    }

    this.start(playable, byItself);
  }

  // A shelved briefing standing paused gives its place to a newer one, and stands again behind it.
  private makeWay(): void {
    const { current } = this;
    const [upcoming] = this.waiting;

    if (current === null || upcoming === undefined) return;
    if (!this.shelved.has(current.playable.key) || this.shelved.has(upcoming.playable.key)) return;

    this.stepBehind(current);
  }

  // The shelved briefing standing goes behind all that waits here, other shelved ones among them.
  private stepBehind(current: Current): void {
    const [upcoming, ...rest] = this.waiting;

    if (upcoming === undefined || this.offering.length > 0) return;

    this.putAway(current);
    this.queue([...rest, { playable: current.playable, byItself: current.byItself }]);
    this.start(upcoming.playable, upcoming.byItself);
  }

  // The keys of the briefings waiting behind the one playing, in the order they will play.
  queued(): string[] {
    return this.waiting.map((one) => one.playable.key);
  }

  // What a closing tab leaves: the briefings nobody has heard yet, in the order they would play.
  left(): HeardBriefing[] {
    const standing = this.current === null || this.current.begun ? [] : [this.current.playable];

    return [...standing, ...this.waiting.map((one) => one.playable)].flatMap(({ heard }) => heard ?? []);
  }

  // The page's own sound has stopped — or the reader left the page and it went with them — or the browser's turn has
  // come to this tab, so a briefing that waited for it plays now, and what waits behind a stopped one is offered.
  resume(): void {
    const current = this.current;

    if (current === null || current.over || this.deps.pagePlaying()) {
      return;
    }

    if (current.held) {
      this.move(current, "loading");
      void this.play(current);
    } else {
      this.offerWaiting();
    }
  }

  // A tab that can play has come, or the briefing playing here stopped after another was claimed for this tab, so what
  // waits behind the stopped one is offered once more.
  offerAgain(): void {
    if (this.current?.stopped !== true) return;

    this.current.offered = false;
    this.offerWaiting();
  }

  // Offers the other tabs, once each time a briefing stops here, what waits behind it but the old ones, which would
  // play in no other tab and keep their place here. The page's own sound keeps it here meanwhile, which the reader
  // listens to; `resume` offers it then.
  private offerWaiting(): void {
    const { others } = this.deps;

    if (others === undefined || this.current?.stopped !== true || this.current.offered || this.offering.length > 0 || this.deps.pagePlaying()) return;

    const now = this.deps.now();
    const left = this.waiting.flatMap(({ playable: { heard } }) => (heard === null || isOld(heard, now) ? [] : heard));

    this.current.offered = true;

    if (left.length > 0) void this.offer(others, left, true);
  }

  // This tab claims what it offers as well, last of all, so what no other tab takes comes back to its place.
  private async offer(others: OtherTabs, left: HeardBriefing[], stays: boolean): Promise<void> {
    const { stops } = this;
    const order = this.queued();
    const kept = this.waiting.filter(({ playable: { heard } }) => heard === null || !left.includes(heard));

    this.offering = [...this.offering, ...left];
    this.queue(kept);

    const name = others.offer(left, stays);
    const won = (await Promise.all(left.map((heard) => this.win(heard, name, false)))).filter(
      // A stop may have come after it was won, while the others were not decided yet.
      (playable) => playable !== null && playable.heard !== null && !this.stopped(playable.heard)
    );

    this.offering = this.offering.filter((heard) => !left.includes(heard));

    if (stops === this.stops) {
      const back = won.flatMap((playable) => (playable === null ? [] : [{ playable, byItself: true }]));
      const place = ({ playable: { key } }: Waiting): number => order.indexOf(key);
      const stayed = this.waiting.filter((one) => place(one) >= 0);

      this.queue([...[...back, ...stayed].sort((one, two) => place(one) - place(two)), ...this.waiting.filter((one) => place(one) < 0)]);
    }

    if (this.current === null) {
      void this.next();
    } else {
      this.offerWaiting();
      this.makeWay();
    }
  }

  // This device's mute changed (docs/web.md, 「Messages」, the briefing's player, 「Muted on this device」). Muted, the
  // briefing standing goes silent where it is and plays on, and one held behind the page's own sound, heard by
  // nobody now, starts. Lifted, the one playing is heard from where it is, and the press that lifted it, the reader's,
  // takes the sound from every other player as starting a briefing does.
  followMute(): void {
    const current = this.current;

    if (current === null || current.over) {
      return;
    }

    const muted = this.silenced(current.playable.key, current.byItself);

    current.sound.muted = muted;
    this.tell(current);

    if (muted) {
      if (current.held) void this.play(current);
    } else if (!current.sound.paused) {
      playAlone(current.sound, this.deps.players());
    }
  }

  // A live talk began in this tab. A late briefing standing here that has not begun is kept paused; those waiting are as
  // their place comes up. Told before `followMute`, which silences the rest, a late one that has begun among them.
  talkBegins(): void {
    const { current } = this;

    if (current === null) return;
    if ((this.deps.others?.askedAt() ?? null) !== null) this.delayed();
    if (current.begun) return;

    const { playable, byItself } = current;
    const stands = current.stopped || this.shelved.has(playable.key);

    this.keepFromTalk(playable);

    if (stands || !this.shelved.has(playable.key)) return;

    this.putAway(current);
    this.queue([{ playable, byItself }, ...this.waiting]);
    void this.next();
  }

  // What this tab has was kept from playing by another tab's voice.
  private delayed(): void {
    for (const key of this.keys()) this.late.add(key);
  }

  // Whether what comes now stands behind a late one, but for a shelved one, which makes way.
  private behindLate(): boolean {
    return this.keys().some((key) => this.late.has(key) && !this.shelved.has(key));
  }

  // The keys of all this tab has, what it is offering the others among them.
  private keys(): string[] {
    return [...this.standing().map(({ playable }) => playable.key), ...this.offering.map(({ id }) => briefingKey(id))];
  }

  private standing(): Waiting[] {
    return this.current === null ? this.waiting : [this.current, ...this.waiting];
  }

  // A talk's line has no player to stay in, and the trial voice is asked for at a press.
  private owe({ key, talkLine, heard }: Playable): void {
    this.late.add(key);
    if (talkLine === null && heard !== null) this.owed.add(key);
  }

  private keepFromTalk({ key, talkLine, heard }: Playable): void {
    if (!this.inTalk() || !this.late.has(key) || talkLine !== null || heard === null) return;

    this.owed.add(key);
    this.shelved.add(key);
  }

  // A shelved one waits for a press, so a live talk silences nothing of it.
  private silenced(key: string, byItself: boolean): boolean {
    return this.deps.muted() || (byItself && !this.shelved.has(key) && this.inTalk());
  }

  private inTalk(): boolean {
    return this.deps.talking?.() === true;
  }

  // The browser freezes the page: what nobody has heard yet is for the tabs awake, and comes back here once the page
  // thaws where none took it. A briefing already begun stays, stopped until then.
  freeze(): void {
    const { others } = this.deps;

    if (others === undefined) return;

    const left = this.left();

    this.frozen = true;
    this.withdraw();
    for (const key of [...this.keys(), ...this.pending.keys()]) this.late.add(key);
    for (const { playable } of this.standing()) this.owe(playable);

    if (this.current !== null && !this.current.begun && this.current.playable.heard !== null) this.finish(this.current.playable.key);
    if (left.length > 0) void this.offer(others, left, false);
  }

  thaw(): void {
    this.frozen = false;
  }

  // Takes back every claim that is not decided yet, which the other tabs then decide without this one.
  private withdraw(): void {
    for (const pending of this.pending.values()) pending.withdrawn = true;

    this.channel?.post({ kind: "gone", tab: this.deps.tab });
  }

  close(): void {
    this.closed = true;
    this.withdraw();
    this.queue([]);
    this.stops += 1;

    if (this.current !== null) {
      this.finish(this.current.playable.key);
    }

    this.channel?.close();
  }

  // The claims every tab made, where this tab's comes first; none where another's does. What this tab offered itself is
  // its own until the tab that won it takes it: where that one goes or says nothing, this tab claims it anew.
  private async claim(key: string, chatId: number, handed: boolean, own: boolean): Promise<Claim[] | null> {
    const mine: Claim = { tab: this.deps.tab, rank: this.rankFor(chatId, handed), tabRank: this.deps.rank() };

    if (this.channel === null) return [mine];

    const pending: Pending = { claims: [mine, ...(this.early.get(key) ?? [])], yielded: false, withdrawn: false, winner: null };

    this.early.delete(key);
    this.pending.set(key, pending);
    this.channel.post({ kind: "claim", key, ...mine });
    await this.deps.wait(CLAIM_MS);

    const winner = claimWinner(pending.claims);
    const lost = winner !== null && winner !== this.deps.tab;

    if (own && lost && !pending.yielded && !pending.withdrawn) await this.wordOf(winner, pending);

    this.pending.delete(key);

    if (this.closed || pending.yielded) return null;

    // Thawed, the tab claims anew what no other took meanwhile.
    if (pending.withdrawn || (own && lost)) return await this.claim(key, chatId, handed, own);

    return lost ? null : pending.claims;
  }

  // Waits until the winning tab takes the briefing or goes, and no longer than it may take to say so.
  private async wordOf(tab: string, pending: Pending): Promise<void> {
    await Promise.race([this.deps.wait(TAKEN_MS), new Promise<void>((answered) => (pending.winner = { tab, answered }))]);
  }

  // A tab has a room only while its briefings go on by themselves, so a room is never kept from the other tabs by one
  // that stopped, nor by the page's own sound, which may be long.
  private rankFor(chatId: number, handed: boolean): number {
    const { others } = this.deps;
    const own = this.deps.rank();

    if (handed && this.inTalk()) return own + TALKING_BEHIND;
    if (this.frozen) return own + FROZEN_BEHIND;
    if (others === undefined || own < 0) return own;

    const rank = own === HIDDEN_RANK && !this.sounded ? own + UNSOUNDED_BEHIND : own;

    if (this.lastInLine()) return rank + STOPPED_BEHIND;
    if (this.current?.stopped === true || (this.current?.held === true && others.askedAt() === null)) return rank;

    return this.has(chatId) ? Math.min(rank, SAME_ROOM_RANK) : rank;
  }

  // Whether every other tab comes before this one: its briefing has stopped, and nothing waits here to be offered,
  // which a later one of its room would overtake.
  private lastInLine(): boolean {
    const { current } = this;

    return current?.stopped === true && (current.offered || !this.waiting.some((one) => one.playable.heard !== null));
  }

  // Whether a briefing of the room stands or waits here to play by itself.
  private has(chatId: number): boolean {
    const goesOn = (playable: Playable): boolean => playable.chatId === chatId && !this.shelved.has(playable.key);

    return (this.current !== null && goesOn(this.current.playable) && !this.current.roomLeft) || this.waiting.some((one) => goesOn(one.playable));
  }

  private word(word: ClaimWord): void {
    if (word.kind === "gone") {
      this.forgetClaims(word.tab);

      return;
    }

    const pending = this.pending.get(word.key);

    if (word.kind === "taken") {
      this.taken.add(word.key);

      if (pending !== undefined) {
        pending.yielded = true;
        pending.winner?.answered();
      }

      return;
    }

    const claim: Claim = { tab: word.tab, rank: word.rank, tabRank: word.tabRank };

    if (pending !== undefined) {
      pending.claims.push(claim);
    } else if (this.current?.playable.key === word.key) {
      // A tab that heard it after this one had already taken it.
      this.channel?.post({ kind: "taken", key: word.key, tab: this.deps.tab });
    } else {
      this.keepEarly(word.key, claim);
    }
  }

  private forgetClaims(tab: string): void {
    const others = (claims: Claim[]): Claim[] => claims.filter((claim) => claim.tab !== tab);

    for (const pending of this.pending.values()) {
      pending.claims = others(pending.claims);
      if (pending.winner?.tab === tab) pending.winner.answered();
    }
    for (const [key, claims] of this.early) this.early.set(key, others(claims));
  }

  // Kept for the few that can still be heard: a briefing this tab never hears leaves its claims
  // here, and the oldest go once there are more than a handful.
  private keepEarly(key: string, claim: Claim): void {
    this.early.set(key, [...(this.early.get(key) ?? []), claim]);

    for (const old of this.early.keys()) {
      if (this.early.size <= EARLY_KEPT) {
        break;
      }

      this.early.delete(old);
    }
  }

  private start(playable: Playable, byItself: boolean): void {
    const { key } = playable;

    this.keepFromTalk(playable);

    // A briefing that comes by itself to a device that muted the briefings plays without a sound, and one that comes
    // by itself while the page plays a sound of its own waits behind it (docs/web.md, 「Messages」, the briefing's
    // player); one asked for at a press is neither. A silent one is heard by nobody, so it waits behind nothing
    // but, where its sound was cut off, its end.
    const silent = byItself && this.silenced(key, true);

    if (silent && !this.cut.has(key)) this.shelved.delete(key);

    const shelved = this.shelved.has(key);
    const held = byItself && !silent && !shelved && this.deps.pagePlaying();
    // The handlers reach the briefing they belong to, which is made once its sound is.
    let current!: Current;
    const sound = this.deps.sound(playable.src, {
      // Only a sound that is heard takes the sound from the page's other players.
      playing: () => {
        current.begun = true;
        current.pressed = false;
        this.asked(current);
        this.move(current, "playing");

        if (!current.sound.muted) {
          this.sounded = true;
          playAlone(current.sound, this.deps.players());
        }

        this.tell(current);
      },
      paused: () => {
        current.pressed = false;
        this.paused(current);
      },
      waits: () => {
        current.held = true;
        this.asked(current);
        this.move(current, "waiting");
        this.tell(current);
        void this.dropAllLate();
      },
      delayed: () => this.delayed(),
      gaveWay: () => (playable.talkLine === null ? this.paused(current) : void this.awaitReturn(current)),
      // A talk's line has no player to stay in, so it goes at once.
      ended: () => {
        current.played = true;

        if (playable.talkLine === null) void this.settle(current);
        else this.finish(key);
      },
      thawed: () => this.thawed(current),
      failed: () => this.fail(current, null)
    });

    sound.muted = silent;
    current = { playable, sound, over: false, begun: false, played: false, held, stopped: false, offered: false, roomLeft: false, byItself, pressed: false, awayAt: null, told: null };
    this.current = current;

    if (playable.talkLine === null) this.show(current, held || shelved ? "paused" : "loading");

    // The sound starts by itself as it comes (docs/web.md, 「Messages」, the briefing's player): a briefing is meant to
    // be heard, not waited for, unless the page's own sound stands in the way; that one is played by `resume` once it
    // stops. A browser that will not start a sound nobody pressed for moves it to `blocked`, where the player's own
    // press starts it, as it starts a shelved one.
    if (!held && !shelved) {
      void this.play(current);
    }
  }

  private show(current: Current, phase: BriefingPhase): void {
    const { playable } = current;
    const { key } = playable;

    this.deps.shown.write({
      key,
      to: playable.to,
      title: playable.title,
      phase,
      play: () => {
        this.owed.delete(key);
        current.pressed = true;
        void this.play(current);
      },
      pause: () => current.sound.pause(),
      stop: () => this.stop(current),
      levels: (into) => current.sound.levels(into),
      position: () => current.sound.position(),
      heard: () => !current.sound.muted
    });
  }

  // A talk's line paused by another player has no press to go on with: it waits out the page's sound, and goes where
  // something else paused it.
  private paused(current: Current): void {
    if (current.over) return;

    this.tell(current);

    if (current.playable.talkLine === null) {
      this.move(current, "paused");
      this.standStill(current);
    } else if (this.deps.pagePlaying()) {
      current.held = true;
    } else {
      this.finish(current.playable.key);
    }
  }

  // The freeze stopped it, and nothing here plays it on but a press; one held back is played by `resume`.
  private thawed(current: Current): void {
    if (current.held) return;

    this.owe(current.playable);
    this.paused(current);
  }

  // A talk's line that gave the turn up keeps its place, and the lines after it, until its sound asks again; one that
  // stays away too long goes. A frozen page keeps it until it thaws.
  private async awaitReturn(current: Current): Promise<void> {
    if (current.over) return;

    this.tell(current);

    if (this.frozen) return;

    const awayAt = this.deps.now();

    current.awayAt = awayAt;
    await this.deps.wait(TALK_AWAY_MS);

    if (!current.over && current.awayAt === awayAt) this.finish(current.playable.key);
  }

  // It will not go on by itself, so its room and what waits behind it are for the tabs that can play.
  private standStill(current: Current): void {
    if (current.stopped) return;

    current.stopped = true;
    current.offered = false;
    current.roomLeft = true;
    this.offerWaiting();
  }

  // It plays or waits its turn, so it is no longer away, nor a shelved one nobody has pressed.
  private asked(current: Current): void {
    current.awayAt = null;
    this.shelved.delete(current.playable.key);
    this.goOn(current);
  }

  // It no longer stands still here, so this tab can play what another stopped tab still has waiting, unless a live talk
  // would silence it.
  private goOn(current: Current): void {
    if (!current.stopped) return;

    current.stopped = false;
    if (!this.inTalk()) this.deps.others?.free();
  }

  // A talk's line told as it changes, from when it is first heard until it ends.
  private tell(current: Current, ended?: "ended"): void {
    const { chatId, talkLine } = current.playable;

    if (chatId === null || talkLine === null || current.told === "ended") return;

    const phase = ended ?? (current.sound.muted || current.sound.paused ? "paused" : "playing");

    if (phase === current.told || (current.told === null && phase !== "playing")) return;

    current.told = phase;
    this.deps.sounds(chatId, talkLine, phase);
  }

  // Played to its end: gone after a moment, whatever paused or moved it while it played, unless it was played again in
  // that moment.
  private async settle(current: Current): Promise<void> {
    // It may have come to its end as it waited for its turn; only a wait begun from here on plays it again.
    current.held = false;
    this.move(current, "paused");

    await this.deps.wait(BRIEFING_SETTLE_MS);

    if (current.over || current.held || !current.sound.paused) return;

    this.finish(current.playable.key);
  }

  // A line that has been here a while goes where this tab has waited for another tab's voice since before it came.
  private async dropLate(line: Playable): Promise<void> {
    const { others } = this.deps;

    if (others === undefined) return;

    await this.talkWaitFrom(line.cameAt);

    const askedAt = others.askedAt();

    // A wait begun later has its own while, which `dropAllLate` ends.
    if (askedAt !== null && askedAt <= line.cameAt) this.dropLines((one) => one === line);
  }

  // Every line that has been here a while goes once this tab has waited that long for another tab's voice.
  private async dropAllLate(): Promise<void> {
    const askedAt = this.deps.others?.askedAt() ?? null;

    if (askedAt === null) return;

    await this.talkWaitFrom(askedAt);

    if (this.deps.others?.askedAt() === askedAt) {
      this.dropLines((one) => one.talkLine !== null && one.cameAt + TALK_WAIT_MS <= this.deps.now());
    }
  }

  private async talkWaitFrom(from: number): Promise<void> {
    for (let left = TALK_WAIT_MS; left > 0; left = from + TALK_WAIT_MS - this.deps.now()) await this.deps.wait(left);
  }

  private dropLines(late: (playable: Playable) => boolean): void {
    this.queue(this.waiting.filter((one) => !late(one.playable)));

    if (this.current !== null && late(this.current.playable)) this.finish(this.current.playable.key);
  }

  private move(current: Current, phase: BriefingPhase): void {
    const shown = this.deps.shown.read();

    if (current.over || shown?.key !== current.playable.key) {
      return;
    }

    this.deps.shown.write({ ...shown, phase });
  }

  private async play(current: Current): Promise<void> {
    if (current.over) {
      return;
    }

    current.held = false;

    try {
      await current.sound.play();
    } catch (error) {
      if (current.over || cutShort(error)) {
        return;
      }

      if (refusedUnasked(error)) {
        // A talk's line has no player to press.
        if (current.playable.talkLine === null) {
          this.move(current, "blocked");
          this.standStill(current);
        } else {
          this.finish(current.playable.key);
        }
      } else {
        this.fail(current, error);
      }
    }
  }

  private stop(current: Current): void {
    if (current.over) {
      return;
    }

    // stop-listening is a stop to listening: what waits behind it goes too.
    this.queue([]);
    this.stops += 1;
    this.finish(current.playable.key);
  }

  // One failure may be told twice, by the sound and by its play. An owed one stays for a press, which loads it again, and
  // so does one cut off before its end was told, behind what else waits, with a notice where a press gave no sound.
  private fail(current: Current, error: unknown): void {
    if (current.over) {
      return;
    }

    const { key } = current.playable;
    const { pressed } = current;
    const mayBeCut = this.mayBeCut(current);
    const cutNow = mayBeCut && !this.ends.has(key);

    current.pressed = false;

    if (cutNow) {
      this.cut.set(key, !current.stopped);
      this.shelved.add(key);
      // Heard anew from its start, it is for the other tabs where this one goes.
      current.begun = false;
    } else if (mayBeCut && current.stopped && !pressed) {
      this.owed.add(key);
    } else if (mayBeCut) {
      this.startOver(current);

      return;
    }

    if (this.owed.has(key) || this.cut.has(key)) {
      current.held = false;
      current.sound.pause();
      this.move(current, "paused");
      if (pressed && this.cut.has(key)) this.tellFailed(error);
      // One that breaks at every press keeps nothing behind it from being pressed.
      if (!this.shelved.has(key)) this.standStill(current);
      else if (cutNow || pressed) this.stepBehind(current);
      else this.makeWay();

      return;
    }

    this.finish(key);
    this.tellFailed(error);
  }

  // Whether an engine starting again may have cut the sound off: it was told by its first sound, and its end has not
  // been told or came with a whole sound. A talk's line has no player to stay in, and one kept for a press stays so.
  private mayBeCut({ playable: { key, heard, talkLine }, played }: Current): boolean {
    if (heard?.sounding !== true || talkLine !== null || played || this.shelved.has(key)) return false;

    return this.ends.has(key) ? this.ends.get(key) === true && !this.owed.has(key) : true;
  }

  private tellFailed(error: unknown): void {
    this.deps.failed(error, this.deps.t("voice.briefing.error.play_failed"));
  }

  private finish(key: string): void {
    const current = this.current;

    if (current === null || current.playable.key !== key) {
      return;
    }

    this.putAway(current);
    void this.next();
  }

  private putAway(current: Current): void {
    current.over = true;
    this.current = null;
    this.tell(current, "ended");
    current.sound.pause();
    current.sound.release();
    this.deps.shown.write(null);
    this.goOn(current);
  }

  // The briefing waiting first, played after a breath, unless something else has started meanwhile.
  private async next(): Promise<void> {
    if (this.waiting.length === 0) {
      return;
    }

    await this.deps.wait(BRIEFING_PAUSE_MS);
    // A live talk may have begun since they were put in order.
    this.queue(this.waiting);

    const [upcoming, ...rest] = this.waiting;

    // What is offered may come back ahead of it, and plays then.
    if (this.current === null && this.offering.length === 0 && upcoming !== undefined) {
      this.queue(rest);
      this.start(upcoming.playable, upcoming.byItself);
    }
  }
}

// The page's own element for a briefing's sound. Heard, it is one of the page's players, so a voice
// message started on the room screen pauses it as it pauses any other; silent, it carries no
// player's mark, so nothing pauses it for the sound it does not make. It is marked as the
// briefing's, so the briefing starting does not pause itself. The tap is taken the first time the
// sound is read while it is heard, since the copy of a sound that has not started carries nothing
// to read, and a silent one is never tapped, so nothing of it reaches the page's audio.
export function elementSound(src: string, on: SoundHandlers): BriefingSound {
  const element = document.createElement("audio");
  const listening = new AbortController();
  const options = { signal: listening.signal };
  let tap: Tap | null = null;
  let tapped = false;
  let playedTo = 0;
  // Where it stood as it was last loaded again, which a load that fails may forget.
  let place = 0;

  element.dataset.player = "";
  element.dataset.briefing = "";
  element.hidden = true;
  element.preload = "auto";
  element.src = src;
  element.addEventListener("playing", () => on.playing(), options);
  // A sound ending pauses itself on the way; only a pause before the end is one.
  element.addEventListener("pause", () => {
    if (!element.ended) on.paused();
  }, options);
  element.addEventListener("timeupdate", () => {
    if (element.currentTime === playedTo) return;

    playedTo = element.currentTime;
    on.moved?.(true);
  }, options);
  element.addEventListener("progress", () => on.moved?.(false), options);
  element.addEventListener("canplay", () => on.ready?.(), options);
  element.addEventListener("canplaythrough", () => on.ready?.(), options);
  element.addEventListener("ended", () => on.ended(), options);
  element.addEventListener("error", () => on.failed(), options);
  // Heard as they are caught, so its place stands before anything plays it on.
  document.addEventListener("resume", keepPlace, { ...options, capture: true });
  window.addEventListener("pageshow", (event) => {
    if (event.persisted) keepPlace();
  }, { ...options, capture: true });
  document.body.append(element);

  // A browser that froze the page before the sound's length was known, its data still coming, plays it from its start
  // and never tells its end. Loaded again, it stands where it was, paused.
  function keepPlace(): void {
    if (element.currentTime === 0 || element.ended) return;
    if (!Number.isFinite(element.duration)) loadAgain();
    if (element.paused) on.thawed?.();
  }

  function loadAgain(): void {
    place = element.currentTime || place;
    tap?.release();
    tap = null;
    tapped = false;
    element.load();
    element.currentTime = place;
  }

  return {
    get paused() {
      return element.paused;
    },
    get muted() {
      return element.muted;
    },
    set muted(silent: boolean) {
      element.muted = silent;

      if (silent) delete element.dataset.player;
      else element.dataset.player = "";
    },
    get ready() {
      return element.readyState >= HTMLMediaElement.HAVE_FUTURE_DATA;
    },
    get atEnd() {
      return element.currentTime >= element.duration;
    },
    // Within the press that asks for it, so nothing is awaited between.
    play: () => {
      if (element.error !== null) loadAgain();

      return element.play();
    },
    pause: () => element.pause(),
    levels: (into) => {
      if (element.muted) return false;

      if (!tapped) {
        tapped = true;
        tap = tapOf(element);
      }

      return tap?.levels(into) ?? false;
    },
    position: () => (Number.isFinite(element.duration) && element.duration > 0 ? { at: element.currentTime, length: element.duration } : null),
    release: () => {
      listening.abort();
      tap?.release();
      tap = null;
      element.removeAttribute("src");
      element.load();
      element.remove();
    }
  };
}

// How long the console's server is given to answer about a talk, and to take what one of its lines sounds.
const TALK_ASK_MS = 2_000;

function askTalkHeld(chatId: number): Promise<boolean> {
  return $fetch<{ on: boolean }>(consoleAddress(`/api/rooms/${chatId}/live-talk`), { timeout: TALK_ASK_MS, retry: 0 }).then(
    (answer) => answer.on,
    () => false
  );
}

// What a talk's lines sound here, sent one after another so the other tabs hear it in order. A send that fails moves
// nothing on this device, whose sound goes on.
function talkVoiceSender(): DeskDeps["sounds"] {
  let sent: Promise<unknown> = Promise.resolve();

  return (chatId, briefingId, phase) => {
    sent = sent
      .then(() => $fetch(consoleAddress(`/api/rooms/${chatId}/live-voice`), { method: "POST", body: { briefingId, phase }, timeout: TALK_ASK_MS }))
      .catch(() => {});
  };
}

const CHANNEL = "bmo-briefing";
const HEARD_KEY = "bmo-briefings-heard";

function storedLog(): HeardLog {
  const read = (): Record<string, number> => {
    try {
      return keptHeard(localStorage.getItem(HEARD_KEY), Date.now());
    } catch {
      return {};
    }
  };

  return {
    has: (key) => key in read(),
    add: (key, at) => {
      try {
        localStorage.setItem(HEARD_KEY, JSON.stringify({ ...read(), [key]: at }));
      } catch {
        // Where the browser keeps nothing, each tab's desk remembers what it took and what it heard the others take.
      }
    }
  };
}

function browserChannel(hear: (word: ClaimWord) => void): ClaimChannel | null {
  if (typeof BroadcastChannel === "undefined") {
    return null;
  }

  const channel = new BroadcastChannel(CHANNEL);

  channel.onmessage = (message: MessageEvent<unknown>) => {
    const word = claimWordOf(message.data);

    if (word !== null) {
      hear(word);
    }
  };

  return { post: (word) => channel.postMessage(word), close: () => channel.close() };
}

function tabRank(): number {
  if (document.visibilityState !== "visible") {
    return HIDDEN_RANK;
  }

  return document.hasFocus() ? 0 : 1;
}

// The people directory a console offers a bundle (bmo-ui's `docs/console-bundles.md`), as far as it says who is signed in.
interface PeopleOffer {
  me: () => Promise<{ user: string } | null>;
}

// The console's page, which stays as it takes the player off and puts it back: it does so where it reads its list of
// bundles again and finds a new release of this one.
function consolePage(): Page {
  const people = inject<PeopleOffer | null>("bmo-console-people", null);
  const waiting = useState<LeftWaiting | null>("bmo-briefing-left", () => null);

  return {
    // A directory that does not answer leaves the account unknown.
    reader: async () => (await people?.me().catch(() => null))?.user ?? null,
    leave: (left) => (waiting.value = left),
    follow: (take) => {
      watch(waiting, (left) => {
        if (left === null) return;

        waiting.value = null;
        take(left);
      }, { immediate: true });
    }
  };
}

// The briefings, heard for as long as the piece that calls this stands.
export function useBriefings(t: Translate): void {
  const state = briefingState();
  const queue = briefingQueueState();
  const talking = liveTalkingState();
  const island = useIsland(t);
  const { muted: mute } = useBriefingMute();
  const stopFollowingMute = followBriefingMute(mute);
  // Made as the layout stands, so it hears what a closing tab hands over.
  const { desk, close } = oneVoice(
    (deps) => new BriefingDesk(deps),
    {
      t,
      shown: { read: () => state.value, write: (next) => (state.value = next) },
      queued: (keys) => (queue.value = keys),
      sound: elementSound,
      src: soundAddress,
      players: pagePlayers,
      pagePlaying: pageSoundPlaying,
      muted: () => mute.value,
      talking: () => talking.value,
      talkHeld: askTalkHeld,
      sounds: talkVoiceSender(),
      channel: browserChannel,
      log: storedLog(),
      tab: `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`,
      // The tab that talks takes its talk's lines before any other tab of the browser plays them again, and with them
      // every new briefing; what another tab offers it takes last (`rankFor`).
      rank: () => (talking.value ? -1 : tabRank()),
      now: Date.now,
      wait: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
      failed: (error, fallback) => void island.fail(error, fallback)
    },
    undefined,
    consolePage()
  );

  const stopFollowingEngine = followEngine((event) => {
    const end = briefingEndOfEvent(event);

    if (end !== null) desk.ended(end);

    const heard = briefingOfEvent(event);

    if (heard !== null) {
      void desk.hear(heard);

      return;
    }

    const stop = briefingStopOfEvent(event);

    if (stop !== null) {
      desk.silence(stop);
    }
  });

  // A briefing waits behind the page's own sound; it plays when that sound stops, or when the reader leaves the
  // page and takes it along.
  const stopFollowingPageSound = followPageSound(() => desk.resume());

  watch([mute, talking], ([, talks], [, talked]) => {
    if (talks && !talked) desk.talkBegins();

    desk.followMute();
  });

  const trial = useState<TrialAsk | null>("bmo-briefing-trial", () => null);

  watch(trial, (ask) => {
    if (ask === null) return;

    trial.value = null;
    desk.trial(ask.src, ask.to);
  });

  const trialDrop = useState("bmo-briefing-trial-drop", () => false);

  watch(trialDrop, (asked) => {
    if (!asked) return;

    trialDrop.value = false;
    desk.dropTrial();
  });

  onScopeDispose(() => {
    stopFollowingEngine();
    stopFollowingPageSound();
    stopFollowingMute();

    close();
  });
}
