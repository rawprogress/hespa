/**
 * Paged session history: the PWA subscribes with a tail window (`subscribe.tail`) and
 * loads older pages (`load_older_events`) when the timeline is scrolled to the top or a
 * search jump targets an older message. The store keeps the loaded durable events and
 * rebuilds the timeline from them when an older page is prepended.
 */
import type { ClientFrame, ReplayWindow, SessionEvent } from "./types";

/** Client capability: the daemon honours `subscribe.tail` (see `FEATURE_PAGED_HISTORY`). */
export const FEATURE_PAGED_HISTORY = "paged_history";

/** Events requested when a session opens. */
export const HISTORY_TAIL = 400;

/** Events per older page. */
export const HISTORY_PAGE = 400;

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
}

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
  window: ReplayWindow | null | undefined
): HistoryWindow | null {
  if (!window) return null;
  return {
    sessionId,
    startSeq: events.length ? Math.min(window.start_seq, events[0].seq) : window.start_seq,
    hasOlder: window.has_older,
    loading: false,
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
): Extract<ClientFrame, { type: "load_older_events" }> | null {
  if (!win || !win.hasOlder) return null;
  if (downToSeq === undefined && win.loading) return null;
  if (downToSeq !== undefined && downToSeq >= win.startSeq) return null;
  return {
    type: "load_older_events",
    session_id: win.sessionId,
    before_seq: win.startSeq,
    limit: HISTORY_PAGE,
    ...(downToSeq !== undefined ? { down_to_seq: Math.max(0, downToSeq) } : {}),
  };
}

/** Whether a jump to `seq` has to load older history first. */
export function jumpNeedsOlderHistory(win: HistoryWindow | null, sessionId: string, seq: number): boolean {
  return Boolean(win && win.sessionId === sessionId && win.hasOlder && seq < win.startSeq);
}
