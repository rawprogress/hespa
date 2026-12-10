/**
 * Pure reducers for the per-bot session lists (`sessionsByBot`) driven by the
 * `bot_created`, `session_updated`, `session_deleted`, `epic_planned` and
 * `background_started` frames.
 */
import type { Session } from "./types";

export type SessionsByBot = Record<string, Session[]>;

/** Sidebar order: main, pinned, active, unread, then most recently updated / created. */
export function sortSessions(list: Session[]): Session[] {
  return [...list].sort((a, b) => {
    const mainA = a.kind === "main" ? 0 : 1;
    const mainB = b.kind === "main" ? 0 : 1;
    if (mainA !== mainB) return mainA - mainB;

    const pinA = a.pinned ? 0 : 1;
    const pinB = b.pinned ? 0 : 1;
    if (pinA !== pinB) return pinA - pinB;

    const activeA = a.status === "running" || a.status === "waiting_permission" ? 0 : 1;
    const activeB = b.status === "running" || b.status === "waiting_permission" ? 0 : 1;
    if (activeA !== activeB) return activeA - activeB;

    const unreadA = a.unread_count > 0 ? 0 : 1;
    const unreadB = b.unread_count > 0 ? 0 : 1;
    if (unreadA !== unreadB) return unreadA - unreadB;

    const updDiff = (b.updated_at || "").localeCompare(a.updated_at || "");
    if (updDiff !== 0) return updDiff;
    return (b.created_at || "").localeCompare(a.created_at || "");
  });
}

/** The thread to fall back to: the main session, else the first unarchived, else the first. */
export function mainSessionOf(list: Session[]): Session | null {
  return list.find((s) => s.kind === "main") || list.find((s) => !s.archived) || list[0] || null;
}

/** `bot_created`: puts the bot's main session first, replacing an older copy of it. */
export function applyBotMainSession(
  prev: SessionsByBot,
  botId: string,
  mainSession: Session
): SessionsByBot {
  return {
    ...prev,
    [botId]: [mainSession, ...(prev[botId] || []).filter((s) => s.id !== mainSession.id)],
  };
}

export interface SessionListChange {
  sessionsByBot: SessionsByBot;
  /** Thread to switch to because the active one went away (archived / deleted). */
  fallbackMainId: string | null;
}

/**
 * `session_updated`: upserts the session into its bot's sorted list. When the active
 * session just got archived, `fallbackMainId` names the main (or first unarchived) thread.
 */
export function applySessionUpdated(
  prev: SessionsByBot,
  session: Session,
  activeSessionId: string | null
): SessionListChange {
  const list = prev[session.bot_id] || [];
  const prevItem = list.find((x) => x.id === session.id);
  const nextList = sortSessions(
    prevItem ? list.map((x) => (x.id === session.id ? session : x)) : [...list, session]
  );
  let fallbackMainId: string | null = null;
  if (!prevItem?.archived && session.archived && activeSessionId === session.id) {
    const main = nextList.find((x) => x.kind === "main") || nextList.find((x) => !x.archived);
    fallbackMainId = main?.id ?? null;
  }
  return { sessionsByBot: { ...prev, [session.bot_id]: nextList }, fallbackMainId };
}

/**
 * `session_deleted`: removes the session. When it was the active one, `fallbackMainId`
 * names the thread to open instead (null when the bot has none left).
 */
export function applySessionDeleted(
  prev: SessionsByBot,
  botId: string,
  sessionId: string,
  activeSessionId: string | null
): SessionListChange {
  const nextList = (prev[botId] || []).filter((x) => x.id !== sessionId);
  const fallbackMainId =
    activeSessionId === sessionId ? (mainSessionOf(nextList)?.id ?? null) : null;
  return { sessionsByBot: { ...prev, [botId]: nextList }, fallbackMainId };
}

/** `epic_planned` / `background_started`: appends a new thread unless it is already listed. */
export function addSessionIfAbsent(prev: SessionsByBot, session: Session): SessionsByBot {
  const list = prev[session.bot_id] || [];
  return {
    ...prev,
    [session.bot_id]: list.some((x) => x.id === session.id) ? list : [...list, session],
  };
}
