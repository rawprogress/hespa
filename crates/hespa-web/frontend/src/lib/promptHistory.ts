// Per-thread prompt history for the composer (ArrowUp / ArrowDown), persisted in localStorage.
// Mirrors the TUI: trimmed entries, consecutive duplicates collapsed, newest last, capped at 100.

export const PROMPT_HISTORY_LIMIT = 100;
const KEY_PREFIX = "hespa-prompt-history:";

type StorageLike = Pick<Storage, "getItem" | "setItem">;

function storage(): StorageLike | null {
  try {
    return typeof window !== "undefined" ? window.localStorage : null;
  } catch {
    return null;
  }
}

export function historyKey(sessionId: string): string {
  return `${KEY_PREFIX}${sessionId}`;
}

/** Appends `text` to `history` (pure): trims, skips empty and consecutive duplicates, caps. */
export function appendHistory(history: string[], text: string, limit = PROMPT_HISTORY_LIMIT): string[] {
  const trimmed = text.trim();
  if (!trimmed || history[history.length - 1] === trimmed) return history;
  const next = [...history, trimmed];
  return next.length > limit ? next.slice(next.length - limit) : next;
}

export function loadHistory(sessionId: string, store: StorageLike | null = storage()): string[] {
  if (!store) return [];
  try {
    const raw = store.getItem(historyKey(sessionId));
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function recordPrompt(
  sessionId: string,
  text: string,
  store: StorageLike | null = storage()
): string[] {
  const next = appendHistory(loadHistory(sessionId, store), text);
  if (store) {
    try {
      store.setItem(historyKey(sessionId), JSON.stringify(next));
    } catch {
      // Storage full or disabled: history just isn't persisted.
    }
  }
  return next;
}

/** Cursor state while walking the history: `index` into history, plus the draft to restore. */
export type HistoryCursor = { index: number; draft: string } | null;

/** ArrowUp: previous (older) entry. Returns `null` when there is nothing older. */
export function historyPrev(
  history: string[],
  cursor: HistoryCursor,
  currentText: string
): { cursor: HistoryCursor; text: string } | null {
  if (history.length === 0) return null;
  if (!cursor) {
    const index = history.length - 1;
    return { cursor: { index, draft: currentText }, text: history[index] };
  }
  if (cursor.index === 0) return null;
  const index = cursor.index - 1;
  return { cursor: { index, draft: cursor.draft }, text: history[index] };
}

/** ArrowDown: next (newer) entry, or the saved draft after the newest. `null` when not walking. */
export function historyNext(
  history: string[],
  cursor: HistoryCursor
): { cursor: HistoryCursor; text: string } | null {
  if (!cursor) return null;
  if (cursor.index + 1 < history.length) {
    const index = cursor.index + 1;
    return { cursor: { index, draft: cursor.draft }, text: history[index] };
  }
  return { cursor: null, text: cursor.draft };
}
