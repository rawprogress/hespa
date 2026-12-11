/**
 * Pure session-event reducers for the chat timeline, the live streaming buffers and
 * the permission prompt queues. `store.tsx` feeds every live `event` / `remote_event`
 * frame and every `replay` through these functions.
 */
import type {
  PendingPermission,
  RateLimitStatus,
  SessionEvent,
  SlashCommandInfo,
  TimelineItem,
  WithdrawnPermission,
} from "./types";
import {
  applySubagentActivity,
  applyTaskFinished,
  applyTaskList,
  applyTaskStarted,
  applyToolCall,
  applyToolImage,
} from "./tasks";

/** What one session event does to the client state besides the timeline itself. */
export interface EventEffects {
  mutatesTimeline: boolean;
  liveDeltaText?: string;
  liveDeltaThinking?: string;
  clearLiveText?: boolean;
  clearLiveThinking?: boolean;
  endStream?: boolean;
  permReq?: PendingPermission;
  permResolvedId?: string;
  permCancelled?: { requestId: string; reason: string };
  sessionInit?: Extract<SessionEvent["payload"], { kind: "session_init" }>;
  rateLimit?: RateLimitStatus;
}

export function inspectEventEffects(ev: SessionEvent): EventEffects {
  const p = ev.payload;
  switch (p.kind) {
    case "text_delta":
      return { mutatesTimeline: false, liveDeltaText: p.text || "" };
    case "thinking_delta":
      return { mutatesTimeline: false, liveDeltaThinking: p.text || "" };
    case "assistant_thinking":
      return { mutatesTimeline: Boolean(p.text), clearLiveThinking: true };
    case "assistant_text":
      return { mutatesTimeline: Boolean(p.text), clearLiveText: true };
    case "permission_request":
      return {
        mutatesTimeline: false,
        permReq: {
          request_id: p.request_id,
          session_id: ev.session_id,
          tool_use_id: p.tool_use_id ?? null,
          tool_name: p.tool_name,
          description: p.description ?? null,
          input: p.input,
          ...(p.suggestions?.length ? { suggestions: p.suggestions } : {}),
          created_at: ev.ts,
        },
      };
    case "permission_decision":
      return { mutatesTimeline: false, permResolvedId: p.request_id };
    case "permission_cancelled":
      return {
        mutatesTimeline: false,
        permCancelled: { requestId: p.request_id, reason: p.reason ?? "" },
      };
    case "session_init":
      return { mutatesTimeline: false, sessionInit: p };
    case "rate_limit":
      return { mutatesTimeline: false, rateLimit: p.info };
    case "turn_complete":
      return {
        mutatesTimeline: Boolean(p.usage),
        clearLiveText: true,
        clearLiveThinking: true,
        endStream: true,
      };
    case "error":
      return {
        mutatesTimeline: true,
        clearLiveText: true,
        clearLiveThinking: true,
        endStream: true,
      };
    case "user_message":
    case "tool_call":
    case "tool_result":
    case "subagent_activity":
    case "task_started":
    case "task_finished":
    case "system_notice":
    case "goal_status_changed":
    case "loop_tick":
    case "context_compacted":
      return { mutatesTimeline: true };
    case "deliverables":
      return { mutatesTimeline: Boolean(p.files?.length) };
    case "task_list_updated":
      return { mutatesTimeline: true };
    case "tool_image":
      return { mutatesTimeline: Boolean(p.file) };
    default:
      return { mutatesTimeline: false };
  }
}

/** Applies one event to the timeline; returns `prev` unchanged when nothing is added. */
export function appendEventToTimeline(prev: TimelineItem[], ev: SessionEvent): TimelineItem[] {
  const p = ev.payload;
  const pushUnique = (item: TimelineItem): TimelineItem[] =>
    prev.some((x) => x.id === item.id) ? prev : [...prev, item];

  switch (p.kind) {
    case "user_message":
      return pushUnique({
        id: `u-${ev.seq}-${p.delivery_id}`,
        kind: "user",
        seq: ev.seq,
        text: p.text || "",
        attachments: p.attachments || [],
        ts: ev.ts,
      });
    case "assistant_thinking":
      if (!p.text) return prev;
      return pushUnique({
        id: `th-${ev.seq}`,
        kind: "thinking",
        text: p.text,
        duration_ms: p.duration_ms,
      });
    case "assistant_text":
      if (!p.text) return prev;
      return pushUnique({
        id: `a-${ev.seq}`,
        kind: "assistant",
        seq: ev.seq,
        text: p.text,
      });
    case "tool_call":
      return applyToolCall(prev, ev, p);
    case "subagent_activity":
      return applySubagentActivity(prev, ev, p);
    case "task_started":
      return applyTaskStarted(prev, ev, p);
    case "task_finished":
      return applyTaskFinished(prev, ev, p);
    case "tool_result": {
      const idx = prev.findIndex(
        (it) => it.kind === "tool" && it.tool_use_id === p.tool_use_id
      );
      if (idx < 0) return prev;
      const existing = prev[idx];
      if (existing.kind !== "tool") return prev;
      const items = [...prev];
      items[idx] = {
        ...existing,
        result: p.content ?? "",
        is_error: Boolean(p.is_error),
      };
      return items;
    }
    case "turn_complete":
      if (!p.usage) return prev;
      return pushUnique({
        id: `tm-${ev.seq}`,
        kind: "turn_meta",
        usage: p.usage,
      });
    case "error":
      return pushUnique({
        id: `err-${ev.seq}`,
        kind: "notice",
        text: p.message || "Session error",
        err: true,
      });
    case "system_notice":
      return pushUnique({
        id: `sys-${ev.seq}`,
        kind: "notice",
        text: p.message || "",
        err: false,
      });
    case "goal_status_changed":
      return pushUnique({
        id: `gd-${ev.seq}`,
        kind: "goal_divider",
        status: p.status,
        turns_used: p.turns_used,
        max_turns: p.max_turns,
        detail: p.detail || "",
      });
    case "loop_tick":
      return pushUnique({
        id: `ld-${ev.seq}`,
        kind: "loop_divider",
        tick: p.tick,
        max_ticks: p.max_ticks,
        detail: p.detail || "",
      });
    case "deliverables":
      if (!p.files?.length) return prev;
      return pushUnique({
        id: `del-${ev.seq}`,
        kind: "deliverables",
        files: p.files,
      });
    case "context_compacted":
      return pushUnique({
        id: `cc-${ev.seq}`,
        kind: "compact_divider",
        trigger: p.trigger || "auto",
        pre_tokens: p.pre_tokens ?? null,
        post_tokens: p.post_tokens ?? null,
      });
    case "task_list_updated":
      return applyTaskList(prev, ev, p);
    case "tool_image":
      return applyToolImage(prev, ev, p);
    default:
      return prev;
  }
}

export interface ReplayResult {
  items: TimelineItem[];
  maxSeq: number;
  sessionModel: string | null;
  slashCommands: SlashCommandInfo[];
  rateLimit: RateLimitStatus | null;
}

/** Folds a `replay` batch onto `initialItems` (empty for a full replay). */
export function buildTimelineFromReplay(
  events: SessionEvent[],
  initialItems: TimelineItem[] = []
): ReplayResult {
  let items = initialItems;
  let maxSeq = 0;
  let sessionModel: string | null = null;
  let slashCommands: SlashCommandInfo[] = [];
  let rateLimit: RateLimitStatus | null = null;

  for (const ev of events) {
    if (ev.seq > maxSeq) maxSeq = ev.seq;
    const fx = inspectEventEffects(ev);
    if (fx.mutatesTimeline) {
      items = appendEventToTimeline(items, ev);
    }
    if (fx.sessionInit) {
      if (fx.sessionInit.model) sessionModel = fx.sessionInit.model;
      if (fx.sessionInit.slash_commands?.length) slashCommands = fx.sessionInit.slash_commands;
    }
    if (fx.rateLimit) rateLimit = fx.rateLimit;
  }
  return { items, maxSeq, sessionModel, slashCommands, rateLimit };
}

/** Next value of a live streaming buffer (`liveText` / `liveThinking`): a clear wins over a delta. */
export function nextLiveBuffer(
  prev: string,
  delta: string | undefined,
  clear: boolean | undefined
): string {
  if (clear) return "";
  return delta ? prev + delta : prev;
}

/** Next `isStreaming` flag: any delta starts streaming, `endStream` stops it. */
export function nextIsStreaming(prev: boolean, fx: EventEffects): boolean {
  if (fx.endStream) return false;
  if (fx.liveDeltaText || fx.liveDeltaThinking) return true;
  return prev;
}

/** Adds a permission prompt unless one with the same `request_id` is already queued. */
export function addPendingPermission(
  prev: PendingPermission[],
  req: PendingPermission
): PendingPermission[] {
  return prev.some((x) => x.request_id === req.request_id) ? prev : [...prev, req];
}

/** Removes the prompt with `requestId`; returns `prev` when it is not queued. */
export function removePermission<T extends { request_id: string }>(
  prev: T[],
  requestId: string
): T[] {
  return prev.some((x) => x.request_id === requestId)
    ? prev.filter((x) => x.request_id !== requestId)
    : prev;
}

/**
 * Records a prompt the engine withdrew while it was shown. `shown` is the pending prompt
 * at cancel time (`undefined` when it was never shown or already answered: no-op).
 */
export function withdrawPermission(
  prev: WithdrawnPermission[],
  shown: PendingPermission | undefined,
  reason: string
): WithdrawnPermission[] {
  if (!shown) return prev;
  return prev.some((w) => w.request_id === shown.request_id)
    ? prev
    : [...prev, { ...shown, reason }];
}
