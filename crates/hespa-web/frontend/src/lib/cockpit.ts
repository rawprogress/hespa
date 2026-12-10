// "What needs me?" cockpit: the cross-bot Needs-You queue and the Mission Control
// overview of everything running. Mirrors `crates/hespa-proto/src/cockpit.rs`.
//
// Lives in its own context so the 2s Mission Control poll and Needs-You pushes do not
// re-render the whole workspace store.

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type {
  ActiveView,
  ClientFrame,
  KanbanShipState,
  MissionShipping,
  ServerFrame,
  MissionSnapshot,
  NeedsYouAction,
  NeedsYouActionKind,
  NeedsYouItem,
  NeedsYouKind,
  NeedsYouSnapshot,
  NeedsYouUrgency,
  ParkAction,
} from "./types";

type SendFrame = (frame: ClientFrame, opts?: { silent?: boolean }) => boolean;
type ShowToast = (text: string, ok?: boolean) => void;

/** Client capability advertised in `hello` (`hespa_proto::FEATURE_NEEDS_YOU`). */
export const FEATURE_NEEDS_YOU = "needs_you";

/** Mission Control refresh interval while the view is visible. */
const MISSION_POLL_MS = 2000;
/** Remote items are not pushed: re-query mesh hosts this often while Needs-You is open. */
const REMOTE_REFRESH_MS = 30_000;
/** Safety net: an answered item stays hidden at most this long without a reply. */
export const ACTED_SUPPRESS_MS = 15_000;

export const NEEDS_YOU_KIND_LABELS: Record<NeedsYouKind, string> = {
  permission: "Permission",
  question: "Question",
  plan_review: "Plan review",
  gate_failed: "Gate failed",
  kanban_blocked: "Blocked",
  goal_paused: "Goal paused",
  job_failed: "Job failed",
  dead_letter: "Undelivered",
  kanban_review: "Review",
  kanban_plan: "Epic plan",
  proposal: "Proposal",
  inbox_item: "Inbox",
  run_stalled: "Stalled",
  resume_exhausted: "Restart loop",
};

export const NEEDS_YOU_ACTION_LABELS: Record<NeedsYouActionKind, string> = {
  allow: "Allow",
  allow_always: "Always allow",
  deny: "Deny",
  answer: "Answer",
  approve: "Approve",
  reject: "Reject",
  resume: "Resume",
  reply: "Reply",
  ack: "Ack",
};

const URGENCY_RANK: Record<NeedsYouUrgency, number> = { high: 2, normal: 1, low: 0 };

/** Most urgent first, then oldest first, then by id (`sort_needs_you`). */
export function sortNeedsYou(items: NeedsYouItem[]): NeedsYouItem[] {
  return [...items].sort((a, b) => {
    const u = (URGENCY_RANK[b.urgency] ?? 1) - (URGENCY_RANK[a.urgency] ?? 1);
    if (u !== 0) return u;
    const ta = Date.parse(a.created_at) || 0;
    const tb = Date.parse(b.created_at) || 0;
    if (ta !== tb) return ta - tb;
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
}

/** Unique key of an item across hosts. */
export function needsYouKey(item: { id: string; host?: string | null }): string {
  return `${item.host ?? ""}\u0000${item.id}`;
}

/** `host/bot` (or just `bot`) label (`NeedsYouItem::origin_label`). */
export function needsYouOrigin(item: NeedsYouItem): string {
  const bot = item.bot_name.trim();
  if (item.host) return bot ? `${item.host}/${bot}` : item.host;
  return bot || "hespa";
}

export function urgentCount(snapshot: NeedsYouSnapshot | null): number {
  return snapshot ? snapshot.items.filter((i) => i.urgency === "high").length : 0;
}

export function missionTotal(snapshot: MissionSnapshot | null): number {
  if (!snapshot) return 0;
  return (
    snapshot.turns.length +
    snapshot.goals.length +
    snapshot.loops.length +
    snapshot.jobs.length +
    snapshot.kanban.length +
    snapshot.background.length +
    snapshot.waiting.length +
    snapshot.shipping.length
  );
}

/** Current CI round of a card awaiting CI (1 = first run; each CI-fix turn starts a new one). */
export function shippingCiRound(row: MissionShipping): number {
  return row.ship.ci_fix_rounds + 1;
}

/** Last observed check state: `passing`, `pending (2)`, `failing: test, lint` (`checks_label`). */
export function shippingChecksLabel(row: MissionShipping): string {
  const { ci, failing_checks, pending_checks } = row.ship;
  if (ci === "failing" && failing_checks.length > 0) return `failing: ${failing_checks.join(", ")}`;
  if (ci === "pending" && pending_checks.length > 0) return `pending (${pending_checks.length})`;
  return ci;
}

function normalizeShip(raw: Partial<KanbanShipState> | null | undefined): KanbanShipState {
  const s = raw ?? {};
  return {
    pr_number: s.pr_number ?? null,
    base_branch: s.base_branch ?? null,
    head_sha: s.head_sha ?? null,
    ci: s.ci ?? "unknown",
    failing_checks: Array.isArray(s.failing_checks) ? s.failing_checks : [],
    pending_checks: Array.isArray(s.pending_checks) ? s.pending_checks : [],
    fix_dispatched_sha: s.fix_dispatched_sha ?? null,
    ci_fix_rounds: s.ci_fix_rounds ?? 0,
    review_rounds: s.review_rounds ?? 0,
    merge: s.merge ?? "none",
    checked_at: s.checked_at ?? null,
    note: s.note ?? null,
  };
}

/** Compact age / runtime label: `42s`, `5m`, `3h12m`, `2d` (`compact_duration`). */
export function compactDuration(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86_400) {
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    return m === 0 ? `${h}h` : `${h}h${String(m).padStart(2, "0")}m`;
  }
  return `${Math.floor(s / 86_400)}d`;
}

/** [`compactDuration`] of the time elapsed since `since` (ISO string or epoch ms). */
export function compactAge(now: number, since: string | number | null | undefined): string | null {
  if (since == null) return null;
  const t = typeof since === "number" ? since : Date.parse(since);
  if (!Number.isFinite(t)) return null;
  return compactDuration((now - t) / 1000);
}

/** Current time, re-rendered every `intervalMs` (ages and runtimes tick). */
export function useNow(intervalMs = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(t);
  }, [intervalMs]);
  return now;
}

/** Validates a `needs_you` / `needs_you_updated` snapshot, filling optional fields. */
export function normalizeNeedsYou(raw: unknown): NeedsYouSnapshot | null {
  if (!raw || typeof raw !== "object") return null;
  const s = raw as Partial<NeedsYouSnapshot>;
  return {
    items: Array.isArray(s.items)
      ? s.items.map((i) => ({
          ...i,
          bot_name: i.bot_name ?? "",
          detail: i.detail ?? "",
          actions: Array.isArray(i.actions) ? i.actions : [],
        }))
      : [],
    hosts: Array.isArray(s.hosts) ? s.hosts : [],
    truncated: typeof s.truncated === "number" ? s.truncated : 0,
    generated_at: s.generated_at ?? new Date().toISOString(),
  };
}

/** Validates a `mission_control` snapshot, defaulting missing sections to empty lists. */
export function normalizeMission(raw: unknown): MissionSnapshot | null {
  if (!raw || typeof raw !== "object") return null;
  const s = raw as Partial<MissionSnapshot>;
  return {
    turns: Array.isArray(s.turns) ? s.turns : [],
    goals: Array.isArray(s.goals) ? s.goals : [],
    loops: Array.isArray(s.loops) ? s.loops : [],
    jobs: Array.isArray(s.jobs) ? s.jobs : [],
    kanban: Array.isArray(s.kanban) ? s.kanban : [],
    background: Array.isArray(s.background) ? s.background : [],
    waiting: Array.isArray(s.waiting) ? s.waiting : [],
    shipping: Array.isArray(s.shipping)
      ? s.shipping.map((row) => ({ ...row, bot_name: row.bot_name ?? "", ship: normalizeShip(row.ship) }))
      : [],
    generated_at: s.generated_at ?? new Date().toISOString(),
  };
}

/** Replaces the local (host-less) items, keeping remote items and host statuses (`merge_local`). */
export function mergeLocal(prev: NeedsYouSnapshot | null, local: NeedsYouSnapshot): NeedsYouSnapshot {
  if (!prev) return local;
  return {
    items: sortNeedsYou([
      ...prev.items.filter((i) => !!i.host),
      ...local.items.filter((i) => !i.host),
    ]),
    hosts: prev.hosts,
    truncated: local.truncated,
    generated_at: local.generated_at,
  };
}

/** Drops the item with `key` (see [`needsYouKey`]); a null snapshot stays null. */
export function removeNeedsYouItem(
  prev: NeedsYouSnapshot | null,
  key: string
): NeedsYouSnapshot | null {
  return prev ? { ...prev, items: prev.items.filter((i) => needsYouKey(i) !== key) } : prev;
}

/**
 * Hides items answered locally but not yet confirmed by the daemon. Entries of `acted`
 * (key -> sent-at epoch ms) older than `ttlMs` are expired from the map first.
 */
export function hideActedItems(
  snap: NeedsYouSnapshot,
  acted: Map<string, number>,
  now: number,
  ttlMs: number = ACTED_SUPPRESS_MS
): NeedsYouSnapshot {
  if (acted.size === 0) return snap;
  for (const [k, at] of acted) if (now - at > ttlMs) acted.delete(k);
  return { ...snap, items: snap.items.filter((i) => !acted.has(needsYouKey(i))) };
}

export interface CockpitState {
  /** Needs-You queue (null until the first reply). */
  needsYou: NeedsYouSnapshot | null;
  /** Mission Control overview (null until fetched; polled only while the view is open). */
  mission: MissionSnapshot | null;
  /** Epoch ms of the last Mission Control snapshot. */
  missionReceivedAt: number;
  refreshNeedsYou: (includeRemote?: boolean) => void;
  refreshMission: () => void;
  /** Answers an item; it disappears optimistically and comes back if the daemon errors. */
  actNeedsYou: (item: NeedsYouItem, action: NeedsYouAction) => void;
  /** Resumes a run waiting for a rate-limit reset now, or cancels the wait. */
  actPark: (sessionId: string, action: ParkAction) => void;
}

export interface CockpitController {
  value: CockpitState;
  /** Feeds `needs_you`, `needs_you_updated`, `needs_you_acted` and `mission_control`; returns true when handled. */
  handleFrame: (msg: ServerFrame) => boolean;
  /** Call after `hello_ack`: fetches the badge count. */
  onHello: () => void;
  /** Call on every `error` frame: refetches when an answer was in flight. */
  onError: () => void;
}

const CockpitContext = createContext<CockpitState | null>(null);

export const CockpitProvider = CockpitContext.Provider;

export function useCockpit(): CockpitState {
  const ctx = useContext(CockpitContext);
  if (!ctx) throw new Error("useCockpit must be used inside HespaProvider");
  return ctx;
}

export function useCockpitController(
  sendFrame: SendFrame,
  showToast: ShowToast,
  activeView: ActiveView,
  connected: boolean
): CockpitController {
  const [needsYou, setNeedsYou] = useState<NeedsYouSnapshot | null>(null);
  const [mission, setMission] = useState<MissionSnapshot | null>(null);
  const [missionReceivedAt, setMissionReceivedAt] = useState(0);

  const sendRef = useRef(sendFrame);
  sendRef.current = sendFrame;
  const toastRef = useRef(showToast);
  toastRef.current = showToast;
  const viewRef = useRef(activeView);
  viewRef.current = activeView;
  /** Items answered but not yet confirmed: key -> sent-at (hidden from incoming snapshots). */
  const actedRef = useRef<Map<string, number>>(new Map());

  const hideActed = useCallback(
    (snap: NeedsYouSnapshot): NeedsYouSnapshot =>
      hideActedItems(snap, actedRef.current, Date.now()),
    []
  );

  const refreshNeedsYou = useCallback((includeRemote?: boolean) => {
    const remote = includeRemote ?? viewRef.current === "needs_you";
    sendRef.current({ type: "list_needs_you", include_remote: remote }, { silent: true });
  }, []);

  const refreshMission = useCallback(() => {
    sendRef.current({ type: "list_running" }, { silent: true });
  }, []);

  const actNeedsYou = useCallback((item: NeedsYouItem, action: NeedsYouAction) => {
    const frame: ClientFrame = {
      type: "needs_you_act",
      item_id: item.id,
      action,
      ...(item.host ? { host: item.host } : {}),
    };
    if (!sendRef.current(frame)) return;
    const key = needsYouKey(item);
    actedRef.current.set(key, Date.now());
    setNeedsYou((prev) => removeNeedsYouItem(prev, key));
  }, []);

  const actPark = useCallback((sessionId: string, action: ParkAction) => {
    sendRef.current({ type: "park_act", session_id: sessionId, action });
  }, []);

  const handleFrame = useCallback(
    (msg: ServerFrame): boolean => {
      switch (msg.type) {
        case "needs_you": {
          const snap = normalizeNeedsYou(msg.snapshot);
          if (snap) setNeedsYou(hideActed({ ...snap, items: sortNeedsYou(snap.items) }));
          return true;
        }
        case "needs_you_updated": {
          const snap = normalizeNeedsYou(msg.snapshot);
          if (snap) setNeedsYou((prev) => hideActed(mergeLocal(prev, snap)));
          return true;
        }
        case "needs_you_acted": {
          const id = String(msg.item_id ?? "");
          const host = typeof msg.host === "string" && msg.host ? msg.host : null;
          const key = needsYouKey({ id, host });
          actedRef.current.delete(key);
          setNeedsYou((prev) => removeNeedsYouItem(prev, key));
          const detail = typeof msg.detail === "string" ? msg.detail.trim() : "";
          if (detail) toastRef.current(detail, true);
          return true;
        }
        case "mission_control": {
          const snap = normalizeMission(msg.snapshot);
          if (snap) {
            setMission(snap);
            setMissionReceivedAt(Date.now());
          }
          return true;
        }
        case "park_acted": {
          const sid = String(msg.session_id ?? "");
          setMission((prev) =>
            prev ? { ...prev, waiting: prev.waiting.filter((w) => w.session_id !== sid) } : prev
          );
          const detail = typeof msg.detail === "string" ? msg.detail.trim() : "";
          if (detail) toastRef.current(detail, true);
          sendRef.current({ type: "list_running" }, { silent: true });
          return true;
        }
        default:
          return false;
      }
    },
    [hideActed]
  );

  const onHello = useCallback(() => {
    refreshNeedsYou();
    if (viewRef.current === "mission_control") refreshMission();
  }, [refreshNeedsYou, refreshMission]);

  const onError = useCallback(() => {
    if (actedRef.current.size === 0) return;
    // The daemon rejected an answer (or something else failed meanwhile): show the
    // real queue again instead of the optimistic one.
    actedRef.current.clear();
    refreshNeedsYou();
  }, [refreshNeedsYou]);

  // Needs-You page: full (mesh-wide) snapshot on open, remote items refreshed periodically.
  useEffect(() => {
    if (activeView !== "needs_you" || !connected) return;
    refreshNeedsYou(true);
    const t = window.setInterval(() => {
      if (document.visibilityState !== "hidden") refreshNeedsYou(true);
    }, REMOTE_REFRESH_MS);
    return () => window.clearInterval(t);
  }, [activeView, connected, refreshNeedsYou]);

  // Mission Control: poll only while visible.
  useEffect(() => {
    if (activeView !== "mission_control" || !connected) return;
    refreshMission();
    const t = window.setInterval(() => {
      if (document.visibilityState !== "hidden") refreshMission();
    }, MISSION_POLL_MS);
    return () => window.clearInterval(t);
  }, [activeView, connected, refreshMission]);

  const value = useMemo<CockpitState>(
    () => ({
      needsYou,
      mission,
      missionReceivedAt,
      refreshNeedsYou,
      refreshMission,
      actNeedsYou,
      actPark,
    }),
    [needsYou, mission, missionReceivedAt, refreshNeedsYou, refreshMission, actNeedsYou, actPark]
  );

  return { value, handleFrame, onHello, onError };
}
