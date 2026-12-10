/**
 * Builders and helpers shared by the reducer unit tests (`*.test.ts`). Never imported
 * by application code.
 */
import type {
  EventPayload,
  JobRun,
  KanbanTask,
  NeedsYouItem,
  PendingPermission,
  Session,
  SessionEvent,
  TurnUsage,
} from "./types";

export const SID = "sess-1";

/**
 * Event payload as a test writes it: the generated wire types mark every field the
 * daemon always sends as required, but the reducers must cope with older daemons that
 * omit some, so tests may leave them out.
 */
export type LoosePayload = EventPayload | ({ kind: string } & Record<string, unknown>);

/** Recursively freezes `value` so any mutation by the code under test throws. */
export function deepFreeze<T>(value: T): T {
  if (value && typeof value === "object" && !Object.isFrozen(value)) {
    Object.freeze(value);
    for (const key of Object.keys(value)) {
      deepFreeze((value as Record<string, unknown>)[key]);
    }
  }
  return value;
}

export function ev(seq: number, payload: LoosePayload, sessionId: string = SID): SessionEvent {
  return {
    seq,
    session_id: sessionId,
    ts: `2026-01-01T00:00:${String(seq % 60).padStart(2, "0")}Z`,
    payload: payload as EventPayload,
  };
}

/** Builds a numbered event stream (seq 1..n) from payloads. */
export function stream(...payloads: LoosePayload[]): SessionEvent[] {
  return payloads.map((p, i) => ev(i + 1, p));
}

export const USAGE: TurnUsage = {
  input_tokens: 10,
  output_tokens: 20,
  cache_read_tokens: 0,
  cache_creation_tokens: 0,
  thinking_tokens: 0,
  cost_usd: 0,
  duration_ms: 1200,
};

export function permission(requestId: string, extra: Partial<PendingPermission> = {}): PendingPermission {
  return {
    request_id: requestId,
    session_id: SID,
    tool_use_id: null,
    tool_name: "Bash",
    description: null,
    input: { command: "ls" },
    created_at: "2026-01-01T00:00:00Z",
    ...extra,
  };
}

export function session(id: string, extra: Partial<Session> = {}): Session {
  return {
    id,
    bot_id: "bot-1",
    kind: "thread",
    engine_session_id: "",
    title: id,
    status: "idle",
    parent_id: null,
    worktree_path: null,
    unread_count: 0,
    last_seq: 0,
    pinned: false,
    archived: false,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...extra,
  };
}

export function kanbanTask(id: string, extra: Partial<KanbanTask> = {}): KanbanTask {
  return {
    id,
    board: "default",
    title: id,
    body: "",
    status: "todo",
    assignee_bot_id: null,
    reviewer_bot_id: null,
    workspace_mode: { kind: "bot_cwd" },
    worktree_path: null,
    session_id: null,
    pr_url: null,
    goal_mode: false,
    quality_gate_cmd: null,
    parent_ids: [],
    artifacts: [],
    retries: 0,
    max_retries: 0,
    last_error: null,
    ship: {
      pr_number: null,
      base_branch: null,
      head_sha: null,
      ci: "unknown",
      failing_checks: [],
      pending_checks: [],
      fix_dispatched_sha: null,
      ci_fix_rounds: 0,
      review_rounds: 0,
      merge: "none",
      checked_at: null,
      note: null,
    },
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...extra,
  };
}

export function jobRun(id: string, jobId: string, startedAt: string, extra: Partial<JobRun> = {}): JobRun {
  return {
    id,
    job_id: jobId,
    bot_id: "bot-1",
    trigger: "schedule",
    outcome: "succeeded",
    session_id: null,
    summary: "",
    started_at: startedAt,
    finished_at: null,
    duration_ms: null,
    ...extra,
  };
}

export function needsYouItem(id: string, extra: Partial<NeedsYouItem> = {}): NeedsYouItem {
  return {
    id,
    kind: "permission",
    urgency: "normal",
    bot_name: "coder",
    title: id,
    detail: "",
    created_at: "2026-01-01T00:00:00Z",
    actions: ["allow", "deny"],
    ...extra,
  };
}
