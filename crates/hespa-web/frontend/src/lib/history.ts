/**
 * Paged session history: the PWA subscribes with a tail window (`subscribe.tail`) and
 * loads older pages (`load_older_events`) when the timeline is scrolled to the top. A
 * search jump close before the window loads down to its target; one further back loads
 * a window around it (`load_events_around`) instead. Until newer pages
 * (`load_newer_events`) reach the live tail again, live events are held back so the
 * timeline stays contiguous; "Latest" loads the tail directly.
 *
 * Remote sessions page through the mesh stream (`remote_load_older_events`) when the
 * peer answered `remote_subscribe.tail` with a window.
 *
 * The store keeps the loaded durable events and rebuilds the timeline from them when a
 * page arrives.
 */
import type { ClientFrame, ReplayWindow, SessionEvent } from "./types";

/** Client capability: the daemon honours `subscribe.tail` (see `FEATURE_PAGED_HISTORY`). */
export const FEATURE_PAGED_HISTORY = "paged_history";

/** Events requested when a session opens. */
export const HISTORY_TAIL = 400;

/** Events per older / newer page. */
export const HISTORY_PAGE = 400;

/** Events on each side of a jump target loaded with `load_events_around`. */
export const HISTORY_AROUND = 200;

/** `load_events_around` target that loads the newest events (the live tail). */
export const LATEST_SEQ = Number.MAX_SAFE_INTEGER;

/** Events loaded before a search-jump target, so it does not sit at the very top. */
export const JUMP_CONTEXT_EVENTS = 20;

/** What is loaded of the active session's history. */
export interface HistoryWindow {
  sessionId: string;
  /** Lowest loaded seq; older pages load before it. */
  startSeq: number;
  /** Older events exist on the daemon. */
  hasOlder: boolean;
  /** A `load_older_events` request is in flight. */
  loading: boolean;
  /**
   * Events newer than the loaded ones exist: the window was loaded around a jump target
   * and does not reach the live tail yet (live events are held back meanwhile).
   */
  hasNewer: boolean;
  /** A `load_newer_events` / `load_events_around` request is in flight. */
  loadingNewer: boolean;
  /** Newest loaded seq while `hasNewer` (newer pages load after it), else `null`. */
  endSeq: number | null;
  /** Peer of a remote session (pages travel through the mesh stream). */
  hostName: string | null;
}

/** What a jump to a message outside the loaded window has to load first. */
export type JumpHistoryLoad =
  | { kind: "none" }
  | { kind: "older"; downToSeq: number }
  | { kind: "around"; seq: number };

/** Merges two event lists into one ascending by seq; the first copy of a seq wins. */
export function mergeEvents(a: SessionEvent[], b: SessionEvent[]): SessionEvent[] {
  if (!a.length) return b;
  if (!b.length) return a;
  const out: SessionEvent[] = [];
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    const next =
      j >= b.length || (i < a.length && a[i].seq <= b[j].seq) ? a[i++] : b[j++];
    const last = out[out.length - 1];
    if (last && next.seq > 0 && last.seq === next.seq) continue;
    out.push(next);
  }
  return out;
}

/** The window after a fresh (or reset) replay; `null` when the whole history arrived. */
export function windowFromReplay(
  sessionId: string,
  events: SessionEvent[],
  window: ReplayWindow | null | undefined,
  hostName: string | null = null
): HistoryWindow | null {
  if (!window) return null;
  return {
    sessionId,
    startSeq: events.length ? Math.min(window.start_seq, events[0].seq) : window.start_seq,
    hasOlder: window.has_older,
    loading: false,
    hasNewer: false,
    loadingNewer: false,
    endSeq: null,
    hostName,
  };
}

/** The window after an `events_around` answer (it replaces the loaded events). */
export function windowFromAround(
  sessionId: string,
  events: SessionEvent[],
  startSeq: number,
  hasOlder: boolean,
  hasNewer: boolean
): HistoryWindow {
  return {
    sessionId,
    startSeq,
    hasOlder,
    loading: false,
    hasNewer,
    loadingNewer: false,
    endSeq: hasNewer ? Math.max(lastDurableSeq(events), startSeq - 1) : null,
    hostName: null,
  };
}

/** The window after an `older_events` page for `beforeSeq` arrived. */
export function applyOlderPage(
  win: HistoryWindow,
  beforeSeq: number,
  events: SessionEvent[],
  hasOlder: boolean
): HistoryWindow {
  const first = events.length ? events[0].seq : null;
  if (first !== null && first <= win.startSeq) {
    return { ...win, startSeq: first, hasOlder, loading: false };
  }
  if (first === null && beforeSeq === win.startSeq) {
    return { ...win, hasOlder, loading: false };
  }
  return { ...win, loading: false };
}

/**
 * The `load_older_events` frame for the next page (down to `downToSeq` for a search
 * jump), or `null` when everything is loaded or a plain page is already in flight.
 */
export function olderPageRequest(
  win: HistoryWindow | null,
  downToSeq?: number
): Extract<ClientFrame, { type: "load_older_events" | "remote_load_older_events" }> | null {
  if (!win || !win.hasOlder) return null;
  if (downToSeq === undefined && win.loading) return null;
  if (downToSeq !== undefined && downToSeq >= win.startSeq) return null;
  const page = {
    session_id: win.sessionId,
    before_seq: win.startSeq,
    limit: HISTORY_PAGE,
    ...(downToSeq !== undefined ? { down_to_seq: Math.max(0, downToSeq) } : {}),
  };
  return win.hostName
    ? { type: "remote_load_older_events", host_name: win.hostName, ...page }
    : { type: "load_older_events", ...page };
}

/**
 * The `load_newer_events` frame for the page after the window, or `null` when it reaches
 * the live tail or a page is already in flight.
 */
export function newerPageRequest(
  win: HistoryWindow | null
): Extract<ClientFrame, { type: "load_newer_events" }> | null {
  if (!win || !win.hasNewer || win.endSeq === null || win.loadingNewer || win.hostName) {
    return null;
  }
  return {
    type: "load_newer_events",
    session_id: win.sessionId,
    after_seq: win.endSeq,
    limit: HISTORY_PAGE,
  };
}

/** The `load_events_around` frame for a window around `seq` ([`LATEST_SEQ`]: the tail). */
export function aroundRequest(
  sessionId: string,
  seq: number
): Extract<ClientFrame, { type: "load_events_around" }> {
  return {
    type: "load_events_around",
    session_id: sessionId,
    seq,
    radius: seq === LATEST_SEQ ? HISTORY_TAIL : HISTORY_AROUND,
  };
}

/**
 * The window after a `newer_events` page for `afterSeq` arrived; `null` when the page
 * is stale (the window moved meanwhile).
 */
export function applyNewerPage(
  win: HistoryWindow,
  afterSeq: number,
  events: SessionEvent[],
  hasNewer: boolean
): HistoryWindow | null {
  if (!win.hasNewer || afterSeq !== win.endSeq) return null;
  return {
    ...win,
    hasNewer,
    loadingNewer: false,
    endSeq: hasNewer ? Math.max(lastDurableSeq(events), afterSeq) : null,
  };
}

/**
 * What a jump to `seq` has to load first: the page down to it when it is close before
 * the window, a window around it when it is further back (or newer than a window that
 * does not reach the tail), nothing when it is loaded.
 */
export function jumpHistoryLoad(
  win: HistoryWindow | null,
  sessionId: string,
  seq: number
): JumpHistoryLoad {
  if (!win || win.sessionId !== sessionId || win.hostName) return { kind: "none" };
  if (win.hasOlder && seq < win.startSeq) {
    return win.startSeq - seq <= HISTORY_PAGE
      ? { kind: "older", downToSeq: seq - JUMP_CONTEXT_EVENTS }
      : { kind: "around", seq };
  }
  if (win.hasNewer && win.endSeq !== null && seq > win.endSeq) return { kind: "around", seq };
  return { kind: "none" };
}

/** The newest durable (seq > 0) event's seq in `events`, or 0. */
export function lastDurableSeq(events: SessionEvent[]): number {
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].seq > 0) return events[i].seq;
  }
  return 0;
}
