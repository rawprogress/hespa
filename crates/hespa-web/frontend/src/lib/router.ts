// URL routing for the Web PWA (History API, no router library).
//
// | Path                      | Meaning                                   |
// |---------------------------|-------------------------------------------|
// | `/`                       | Default: first bot's main thread          |
// | `/b/:bot`                 | A bot's main thread (`:bot` = name or id) |
// | `/b/:bot/s/:session`      | A thread; optional `#seq-<n>` jumps to it |
// | `/room/:id`               | A War-Room                                |
// | `/kanban`, `/needs`, …    | Workspace views (see `VIEW_PATHS`)        |
// | `/inbox`, `/settings`     | Inbox sheet / Devices & notifications     |
// | `/channels`               | Channel bridge status                     |
//
// Legacy `/?session=<id>` links (push / ntfy notifications) are still understood.

import type { ActiveView } from "./types";

export type Overlay = "inbox" | "settings" | "channels";

export type Route =
  | { kind: "home" }
  | { kind: "bot"; bot: string }
  | { kind: "session"; bot: string | null; session: string; seq: number | null }
  | { kind: "room"; room: string }
  | { kind: "view"; view: Exclude<ActiveView, "chat"> }
  | { kind: "overlay"; overlay: Overlay };

/** URL segment for every non-chat workspace view. */
export const VIEW_PATHS: Record<Exclude<ActiveView, "chat">, string> = {
  kanban: "kanban",
  playbooks: "playbooks",
  memory: "memory",
  jobs: "jobs",
  hooks: "hooks",
  library: "library",
  knowledge: "knowledge",
  audit: "audit",
  quota: "quota",
  needs_you: "needs",
  mission_control: "running",
};

const PATH_VIEWS: Record<string, Exclude<ActiveView, "chat">> = Object.fromEntries(
  Object.entries(VIEW_PATHS).map(([view, path]) => [path, view as Exclude<ActiveView, "chat">])
);

const OVERLAYS: Overlay[] = ["inbox", "settings", "channels"];

function decode(segment: string): string | null {
  try {
    const value = decodeURIComponent(segment).trim();
    return value || null;
  } catch {
    return null;
  }
}

/** `#seq-<n>` → `n` (positive integers only). */
export function parseSeqHash(hash: string): number | null {
  const m = /^#?seq-(\d{1,15})$/.exec(hash.trim());
  if (!m) return null;
  const n = Number(m[1]);
  return Number.isSafeInteger(n) && n > 0 ? n : null;
}

export function seqHash(seq: number | null | undefined): string {
  return seq && seq > 0 ? `#seq-${seq}` : "";
}

/** Parses a location into a route. Unknown paths fall back to `home`. */
export function parseRoute(pathname: string, search = "", hash = ""): Route {
  const parts = pathname.split("/").filter(Boolean);
  const seq = parseSeqHash(hash);

  if (parts.length === 0) {
    let legacy: string | null = null;
    try {
      legacy = new URLSearchParams(search).get("session")?.trim() || null;
    } catch {
      legacy = null;
    }
    return legacy ? { kind: "session", bot: null, session: legacy, seq } : { kind: "home" };
  }

  const [head, ...rest] = parts;
  if (head === "b") {
    const bot = rest[0] ? decode(rest[0]) : null;
    if (!bot) return { kind: "home" };
    if (rest.length === 1) return { kind: "bot", bot };
    if (rest.length === 3 && rest[1] === "s") {
      const session = decode(rest[2]);
      if (session) return { kind: "session", bot, session, seq };
    }
    return { kind: "bot", bot };
  }
  if (head === "room" && rest.length === 1) {
    const room = decode(rest[0]);
    return room ? { kind: "room", room } : { kind: "home" };
  }
  if (rest.length === 0) {
    const view = PATH_VIEWS[head];
    if (view) return { kind: "view", view };
    if ((OVERLAYS as string[]).includes(head)) return { kind: "overlay", overlay: head as Overlay };
  }
  return { kind: "home" };
}

/** Builds the canonical path (with `#seq-<n>` for session routes that carry one). */
export function buildPath(route: Route): string {
  switch (route.kind) {
    case "home":
      return "/";
    case "bot":
      return `/b/${encodeURIComponent(route.bot)}`;
    case "session": {
      const base = route.bot
        ? `/b/${encodeURIComponent(route.bot)}/s/${encodeURIComponent(route.session)}`
        : `/?session=${encodeURIComponent(route.session)}`;
      return base + seqHash(route.seq);
    }
    case "room":
      return `/room/${encodeURIComponent(route.room)}`;
    case "view":
      return `/${VIEW_PATHS[route.view]}`;
    case "overlay":
      return `/${route.overlay}`;
  }
}

/** Every first path segment the daemon serves the app shell for (kept in sync with the daemon). */
export const CLIENT_ROUTE_ROOTS = ["b", "room", ...Object.values(VIEW_PATHS), ...OVERLAYS];

/** Whether two routes point at the same place (ignoring the seq anchor). */
export function sameTarget(a: Route, b: Route): boolean {
  if (a.kind !== b.kind) return false;
  switch (a.kind) {
    case "home":
      return true;
    case "bot":
      return b.kind === "bot" && a.bot === b.bot;
    case "session":
      return b.kind === "session" && a.session === b.session;
    case "room":
      return b.kind === "room" && a.room === b.room;
    case "view":
      return b.kind === "view" && a.view === b.view;
    case "overlay":
      return b.kind === "overlay" && a.overlay === b.overlay;
  }
}

/** Seq encoded in a timeline item id (`u-12-…`, `a-12`, `tl-12`, …), if any. */
export function timelineItemSeq(id: string): number | null {
  const m = /^(?:u|th|a|tm|err|sys|gd|ld|del|cc|tl)-(\d+)(?:-|$)/.exec(id);
  return m ? Number(m[1]) : null;
}

/**
 * Picks the timeline item to jump to for `seq`: the item with exactly that seq, else the first
 * item after it. Returns `null` when nothing at or after `seq` is loaded.
 */
export function pickJumpTarget(ids: string[], seq: number): { id: string; exact: boolean } | null {
  let best: { id: string; seq: number } | null = null;
  for (const id of ids) {
    const s = timelineItemSeq(id);
    if (s === null || s < seq) continue;
    if (s === seq) return { id, exact: true };
    if (!best || s < best.seq) best = { id, seq: s };
  }
  return best ? { id: best.id, exact: false } : null;
}
