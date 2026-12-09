/**
 * Subagent & engine background task handling.
 *
 * Two independent pieces of state are derived from session events:
 *  1. Timeline items: `Agent`/`Task` tool cards collect their subagent steps
 *     (`subagent_activity`) and task metadata (`task_started` / `task_finished`);
 *     every other task (background shell, Monitor, unknown kinds) becomes a compact
 *     `task` row. Works identically for live events and history replay.
 *  2. Live task state per session (`SessionTasksState`): running tasks from
 *     `background_tasks_changed` snapshots, `task_started` and `task_progress`, plus
 *     recently finished tasks. Feeds the composer chip and the `/tasks` dialog.
 */
import type {
  AgentTaskMeta,
  EventPayload,
  SessionEvent,
  SubagentStep,
  TaskTimelineItem,
  TaskUsage,
  TimelineItem,
  ToolImageRef,
  ToolTimelineItem,
} from "./types";

/** Claude Code tool names that spawn a subagent (`Task` on older Claude versions). */
export const AGENT_TOOL_NAMES: ReadonlySet<string> = new Set(["Agent", "Task"]);

export const TASK_TYPE_AGENT = "local_agent";
export const TASK_TYPE_SHELL = "local_bash";

const MAX_FINISHED_TASKS = 20;

export function isAgentToolItem(item: ToolTimelineItem): boolean {
  return (
    AGENT_TOOL_NAMES.has(item.tool_name) ||
    item.task?.task_type === TASK_TYPE_AGENT ||
    (item.steps?.length ?? 0) > 0
  );
}

function eventTimeMs(ev: SessionEvent): number | null {
  const t = Date.parse(ev.ts);
  return Number.isNaN(t) ? null : t;
}

/** Human label for an engine task type; unknown types are shown verbatim. */
export function taskTypeLabel(taskType: string): string {
  if (taskType === TASK_TYPE_AGENT) return "Subagent";
  if (taskType === TASK_TYPE_SHELL) return "Background shell";
  return taskType || "Task";
}

export type TaskStatusTone = "running" | "success" | "error" | "warning" | "muted";

/** Maps an engine status string (kept verbatim) onto a visual tone. */
export function taskStatusTone(status: string | null | undefined): TaskStatusTone {
  const s = String(status || "").toLowerCase();
  if (!s || s === "running" || s === "pending" || s === "started") return "running";
  if (s === "completed" || s === "success" || s === "succeeded" || s === "done") return "success";
  if (s === "failed" || s === "error" || s === "errored") return "error";
  // The engine process ended before the task finished (synthesized by the daemon).
  if (s === "lost") return "warning";
  return "muted";
}

export function formatTaskDuration(ms: number | null | undefined): string {
  if (ms == null || ms < 0) return "";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)}s`;
  const total = Math.floor(s);
  const m = Math.floor(total / 60);
  const rem = total % 60;
  if (m < 60) return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
  const h = Math.floor(m / 60);
  const rm = m % 60;
  return rm > 0 ? `${h}h ${rm}m` : `${h}h`;
}

/** First non-empty line of a markdown text without inline markup, for one-line summaries. */
export function plainLine(text: string): string {
  const line = text.split("\n").find((l) => l.trim()) ?? "";
  return line.replace(/[`*_~]+/g, "").replace(/^#+\s*/, "").trim();
}

/** Reads `description` / `subagent_type` / `prompt` from an Agent tool input. */
export function agentInputFields(input: unknown): {
  description: string;
  subagentType: string | null;
  prompt: string;
} {
  if (!input || typeof input !== "object") {
    return { description: "", subagentType: null, prompt: typeof input === "string" ? input : "" };
  }
  const obj = input as Record<string, unknown>;
  return {
    description: typeof obj.description === "string" ? obj.description : "",
    subagentType: typeof obj.subagent_type === "string" ? obj.subagent_type : null,
    prompt: typeof obj.prompt === "string" ? obj.prompt : "",
  };
}

// ---------------------------------------------------------------------------
// Timeline
// ---------------------------------------------------------------------------

interface AgentOwner {
  index: number;
  /** `true` when `tool_use_id` is a tool step *inside* a subagent (nested agent). */
  nested: boolean;
}

/**
 * Finds the top-level tool card for `toolUseId`, or the agent card whose subagent
 * steps contain that tool call (nested subagents are flattened into their parent).
 */
function findToolOwner(items: TimelineItem[], toolUseId: string): AgentOwner | null {
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.kind === "tool" && it.tool_use_id === toolUseId) return { index: i, nested: false };
  }
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (
      it.kind === "tool" &&
      it.steps?.some((s) => s.kind === "tool" && s.tool_use_id === toolUseId)
    ) {
      return { index: i, nested: true };
    }
  }
  return null;
}

function replaceAt(items: TimelineItem[], index: number, item: TimelineItem): TimelineItem[] {
  const next = [...items];
  next[index] = item;
  return next;
}

/** Top-level `tool_call`: merges into a placeholder created by early subagent activity. */
export function applyToolCall(
  prev: TimelineItem[],
  ev: SessionEvent,
  p: Extract<EventPayload, { kind: "tool_call" }>
): TimelineItem[] {
  const id = `tc-${ev.seq}-${p.tool_use_id}`;
  const existingIdx = prev.findIndex(
    (it) => it.kind === "tool" && (it.id === id || it.tool_use_id === p.tool_use_id)
  );
  if (existingIdx >= 0) {
    const existing = prev[existingIdx];
    if (existing.kind !== "tool" || existing.input != null) return prev;
    return replaceAt(prev, existingIdx, { ...existing, tool_name: p.tool_name, input: p.input });
  }
  return [
    ...prev,
    {
      id,
      kind: "tool",
      tool_use_id: p.tool_use_id,
      tool_name: p.tool_name,
      input: p.input,
      result: null,
      is_error: false,
    },
  ];
}

function appendStep(steps: SubagentStep[], step: SubagentStep): SubagentStep[] | null {
  if (steps.some((s) => s.id === step.id)) return null;
  return [...steps, step];
}

export function applySubagentActivity(
  prev: TimelineItem[],
  ev: SessionEvent,
  p: Extract<EventPayload, { kind: "subagent_activity" }>
): TimelineItem[] {
  // Images from a subagent's tools show on its agent card.
  if (p.event.kind === "tool_image") return applyToolImage(prev, ev, p.event);
  let items = prev;
  const owner = findToolOwner(items, p.parent_tool_use_id);
  let index: number;
  if (owner) {
    index = owner.index;
  } else {
    // Parent Agent call not seen (yet): keep the steps under a placeholder card.
    items = [
      ...items,
      {
        id: `tc-sub-${p.parent_tool_use_id}`,
        kind: "tool",
        tool_use_id: p.parent_tool_use_id,
        tool_name: "Agent",
        input: null,
        result: null,
        is_error: false,
        steps: [],
        task: null,
      },
    ];
    index = items.length - 1;
  }
  const card = items[index];
  if (card.kind !== "tool") return prev;
  const steps = card.steps ?? [];
  const inner = p.event;
  const stepId = `sa-${ev.seq}-${steps.length}`;
  const seqId = ev.seq > 0 ? `sa-${ev.seq}` : stepId;
  let nextSteps: SubagentStep[] | null = null;

  switch (inner.kind) {
    case "assistant_thinking":
      if (!inner.text) return prev;
      nextSteps = appendStep(steps, {
        id: seqId,
        kind: "thinking",
        text: inner.text,
        duration_ms: inner.duration_ms,
      });
      break;
    case "assistant_text":
      if (!inner.text) return prev;
      nextSteps = appendStep(steps, { id: seqId, kind: "assistant", text: inner.text });
      break;
    case "tool_call":
      if (steps.some((s) => s.kind === "tool" && s.tool_use_id === inner.tool_use_id)) return prev;
      nextSteps = appendStep(steps, {
        id: seqId,
        kind: "tool",
        tool_use_id: inner.tool_use_id,
        tool_name: inner.tool_name,
        input: inner.input,
        result: null,
        is_error: false,
      });
      break;
    case "tool_result": {
      const si = steps.findIndex((s) => s.kind === "tool" && s.tool_use_id === inner.tool_use_id);
      if (si < 0) return prev;
      const step = steps[si];
      if (step.kind !== "tool") return prev;
      nextSteps = [...steps];
      nextSteps[si] = { ...step, result: inner.content ?? "", is_error: Boolean(inner.is_error) };
      break;
    }
    default:
      return prev;
  }
  if (!nextSteps) return prev;
  return replaceAt(items, index, { ...card, steps: nextSteps });
}

export function applyTaskStarted(
  prev: TimelineItem[],
  ev: SessionEvent,
  p: Extract<EventPayload, { kind: "task_started" }>
): TimelineItem[] {
  const startedAt = eventTimeMs(ev);
  if (p.tool_use_id) {
    const owner = findToolOwner(prev, p.tool_use_id);
    if (owner) {
      const card = prev[owner.index];
      if (card.kind === "tool") {
        if (owner.nested) {
          // A subagent spawned by a subagent: its steps already render in the parent card.
          if (p.task_type === TASK_TYPE_AGENT) return prev;
        } else if (AGENT_TOOL_NAMES.has(card.tool_name) || p.task_type === TASK_TYPE_AGENT) {
          const meta: AgentTaskMeta = {
            task_id: p.task_id,
            task_type: p.task_type,
            description: p.description || card.task?.description || "",
            subagent_type: p.subagent_type ?? card.task?.subagent_type ?? null,
            is_backgrounded: Boolean(p.is_backgrounded),
            started_at_ms: card.task?.started_at_ms ?? startedAt,
            finished: card.task?.finished ?? null,
          };
          return replaceAt(prev, owner.index, { ...card, task: meta });
        }
      }
    }
  }
  const id = `task-s-${ev.seq}-${p.task_id}`;
  if (prev.some((it) => it.id === id)) return prev;
  const row: TaskTimelineItem = {
    id,
    kind: "task",
    phase: "started",
    task_id: p.task_id,
    tool_use_id: p.tool_use_id ?? null,
    task_type: p.task_type,
    description: p.description || "",
    subagent_type: p.subagent_type ?? null,
    is_backgrounded: Boolean(p.is_backgrounded),
    status: null,
    summary: "",
    output_file: null,
    usage: null,
    started_at_ms: startedAt,
    finished_at_ms: null,
  };
  return [...prev, row];
}

export function applyTaskFinished(
  prev: TimelineItem[],
  ev: SessionEvent,
  p: Extract<EventPayload, { kind: "task_finished" }>
): TimelineItem[] {
  const finishedAt = eventTimeMs(ev);
  const finished = {
    status: p.status || "completed",
    summary: p.summary || "",
    output_file: p.output_file ?? null,
    usage: p.usage ?? { total_tokens: null, tool_uses: null, duration_ms: null },
    finished_at_ms: finishedAt,
  };

  // 1. Agent card carrying this task.
  const agentIdx = prev.findIndex(
    (it) =>
      it.kind === "tool" &&
      ((it.task && it.task.task_id === p.task_id) ||
        (p.tool_use_id != null && it.tool_use_id === p.tool_use_id && isAgentToolItem(it)))
  );
  if (agentIdx >= 0) {
    const card = prev[agentIdx];
    if (card.kind !== "tool") return prev;
    const input = agentInputFields(card.input);
    const task: AgentTaskMeta = card.task ?? {
      task_id: p.task_id,
      task_type: TASK_TYPE_AGENT,
      description: input.description,
      subagent_type: input.subagentType,
      is_backgrounded: false,
      started_at_ms: null,
      finished: null,
    };
    return replaceAt(prev, agentIdx, { ...card, task: { ...task, finished } });
  }

  // 2. Nested subagent inside another agent card: shown by the parent card already.
  if (p.tool_use_id) {
    const owner = findToolOwner(prev, p.tool_use_id);
    if (owner?.nested) return prev;
  }

  // 3. Compact rows: update the matching "started" row and add a "finished" row.
  const id = `task-f-${ev.seq}-${p.task_id}`;
  if (prev.some((it) => it.id === id)) return prev;
  let items = prev;
  let started: TaskTimelineItem | null = null;
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.kind === "task" && it.phase === "started" && it.task_id === p.task_id) {
      started = it;
      items = replaceAt(items, i, {
        ...it,
        status: finished.status,
        summary: finished.summary,
        output_file: finished.output_file,
        usage: finished.usage,
        finished_at_ms: finishedAt,
      });
      break;
    }
  }
  const row: TaskTimelineItem = {
    id,
    kind: "task",
    phase: "finished",
    task_id: p.task_id,
    tool_use_id: p.tool_use_id ?? started?.tool_use_id ?? null,
    task_type: started?.task_type ?? "",
    description: started?.description ?? "",
    subagent_type: started?.subagent_type ?? null,
    is_backgrounded: started?.is_backgrounded ?? true,
    status: finished.status,
    summary: finished.summary,
    output_file: finished.output_file,
    usage: finished.usage,
    started_at_ms: started?.started_at_ms ?? null,
    finished_at_ms: finishedAt,
  };
  return [...items, row];
}

// ---------------------------------------------------------------------------
// Live per-session task state
// ---------------------------------------------------------------------------

export interface LiveTask {
  task_id: string;
  tool_use_id: string | null;
  task_type: string;
  description: string;
  subagent_type: string | null;
  is_backgrounded: boolean;
  started_at_ms: number | null;
  /** Current activity reported by `task_progress`. */
  activity: string;
  last_tool_name: string | null;
  usage: TaskUsage | null;
  /**
   * `false` when the task is only known from history (started before this page
   * subscribed) and no live event confirmed it is still running.
   */
  confirmed: boolean;
}

export interface FinishedTask {
  task_id: string;
  tool_use_id: string | null;
  task_type: string;
  description: string;
  subagent_type: string | null;
  status: string;
  summary: string;
  output_file: string | null;
  usage: TaskUsage | null;
  started_at_ms: number | null;
  finished_at_ms: number | null;
}

export interface SessionTasksState {
  running: LiveTask[];
  /** Most recent first, capped. */
  finished: FinishedTask[];
  /** `active_count` of the last snapshot that carried no task list (older engines). */
  legacyActiveCount: number;
}

export const EMPTY_TASKS_STATE: SessionTasksState = {
  running: [],
  finished: [],
  legacyActiveCount: 0,
};

const TASK_STATE_KINDS: ReadonlySet<EventPayload["kind"]> = new Set([
  "background_tasks_changed",
  "task_started",
  "task_progress",
  "task_finished",
  "turn_complete",
]);

export function affectsTaskState(kind: EventPayload["kind"]): boolean {
  return TASK_STATE_KINDS.has(kind);
}

/**
 * Pure reducer for one session's task state. `live` is `false` while folding
 * history replay: tasks started there stay unconfirmed until a live event shows them.
 * Returns `state` unchanged (same reference) when nothing changed.
 */
export function reduceTaskState(
  state: SessionTasksState,
  ev: SessionEvent,
  live: boolean
): SessionTasksState {
  const p = ev.payload;
  switch (p.kind) {
    case "background_tasks_changed": {
      const tasks = p.tasks ?? [];
      if (tasks.length === 0 && p.active_count > 0) {
        // Engine reports only a count: keep the list we know, remember the count.
        return p.active_count === state.legacyActiveCount
          ? state
          : { ...state, legacyActiveCount: p.active_count };
      }
      const ids = new Set(tasks.map((t) => t.task_id));
      const now = Date.now();
      const kept = state.running.filter((t) => ids.has(t.task_id) || !t.is_backgrounded);
      const next = kept.map((t) => {
        if (!ids.has(t.task_id)) return t;
        const info = tasks.find((x) => x.task_id === t.task_id);
        return {
          ...t,
          confirmed: true,
          is_backgrounded: true,
          description: t.description || info?.description || "",
          subagent_type: t.subagent_type ?? info?.subagent_type ?? null,
          started_at_ms: t.started_at_ms ?? info?.start_time_ms ?? null,
        };
      });
      for (const info of tasks) {
        if (next.some((t) => t.task_id === info.task_id)) continue;
        if (state.finished.some((f) => f.task_id === info.task_id)) continue;
        next.push({
          task_id: info.task_id,
          tool_use_id: null,
          task_type: info.task_type,
          description: info.description || "",
          subagent_type: info.subagent_type ?? null,
          is_backgrounded: true,
          started_at_ms: info.start_time_ms ?? now,
          activity: "",
          last_tool_name: null,
          usage: null,
          confirmed: true,
        });
      }
      return { ...state, running: next, legacyActiveCount: 0 };
    }
    case "task_started": {
      if (state.finished.some((f) => f.task_id === p.task_id)) return state;
      const existing = state.running.find((t) => t.task_id === p.task_id);
      const task: LiveTask = {
        task_id: p.task_id,
        tool_use_id: p.tool_use_id ?? existing?.tool_use_id ?? null,
        task_type: p.task_type || existing?.task_type || "",
        description: p.description || existing?.description || "",
        subagent_type: p.subagent_type ?? existing?.subagent_type ?? null,
        is_backgrounded: Boolean(p.is_backgrounded),
        started_at_ms: existing?.started_at_ms ?? eventTimeMs(ev) ?? Date.now(),
        activity: existing?.activity ?? "",
        last_tool_name: existing?.last_tool_name ?? null,
        usage: existing?.usage ?? null,
        confirmed: live || Boolean(existing?.confirmed),
      };
      return {
        ...state,
        running: existing
          ? state.running.map((t) => (t.task_id === p.task_id ? task : t))
          : [...state.running, task],
      };
    }
    case "task_progress": {
      if (state.finished.some((f) => f.task_id === p.task_id)) return state;
      const existing = state.running.find((t) => t.task_id === p.task_id);
      const task: LiveTask = existing
        ? {
            ...existing,
            activity: p.description || existing.activity,
            last_tool_name: p.last_tool_name ?? existing.last_tool_name,
            usage: p.usage ?? existing.usage,
            confirmed: existing.confirmed || live,
          }
        : {
            task_id: p.task_id,
            tool_use_id: p.tool_use_id ?? null,
            task_type: "",
            description: "",
            subagent_type: null,
            is_backgrounded: false,
            started_at_ms: null,
            activity: p.description || "",
            last_tool_name: p.last_tool_name ?? null,
            usage: p.usage ?? null,
            confirmed: live,
          };
      return {
        ...state,
        running: existing
          ? state.running.map((t) => (t.task_id === p.task_id ? task : t))
          : [...state.running, task],
      };
    }
    case "task_finished": {
      const existing = state.running.find((t) => t.task_id === p.task_id);
      if (!existing && state.finished.some((f) => f.task_id === p.task_id)) return state;
      const done: FinishedTask = {
        task_id: p.task_id,
        tool_use_id: p.tool_use_id ?? existing?.tool_use_id ?? null,
        task_type: existing?.task_type ?? "",
        description: existing?.description ?? "",
        subagent_type: existing?.subagent_type ?? null,
        status: p.status || "completed",
        summary: p.summary || "",
        output_file: p.output_file ?? null,
        usage: p.usage ?? existing?.usage ?? null,
        started_at_ms: existing?.started_at_ms ?? null,
        finished_at_ms: eventTimeMs(ev) ?? Date.now(),
      };
      return {
        ...state,
        running: state.running.filter((t) => t.task_id !== p.task_id),
        finished: [done, ...state.finished.filter((f) => f.task_id !== p.task_id)].slice(
          0,
          MAX_FINISHED_TASKS
        ),
      };
    }
    case "turn_complete": {
      // Foreground tasks (e.g. a non-backgrounded subagent) cannot outlive their turn.
      const kept = state.running.filter((t) => t.is_backgrounded);
      return kept.length === state.running.length ? state : { ...state, running: kept };
    }
    default:
      return state;
  }
}

export function foldTaskState(
  events: SessionEvent[],
  initial: SessionTasksState = EMPTY_TASKS_STATE
): SessionTasksState {
  let state = initial;
  for (const ev of events) {
    if (affectsTaskState(ev.payload.kind)) state = reduceTaskState(state, ev, false);
  }
  return state;
}

export interface TaskCounts {
  agents: number;
  background: number;
  total: number;
}

/** Counts confirmed running tasks (subagents vs. everything else). */
export function countRunningTasks(state: SessionTasksState): TaskCounts {
  let agents = 0;
  let background = 0;
  for (const t of state.running) {
    if (!t.confirmed) continue;
    if (t.task_type === TASK_TYPE_AGENT) agents += 1;
    else background += 1;
  }
  if (agents + background === 0 && state.legacyActiveCount > 0) {
    background = state.legacyActiveCount;
  }
  return { agents, background, total: agents + background };
}

export function describeTaskCounts(c: TaskCounts): string {
  const parts: string[] = [];
  if (c.agents) parts.push(`${c.agents} ${c.agents === 1 ? "subagent" : "subagents"}`);
  if (c.background) parts.push(`${c.background} background`);
  return parts.join(" · ");
}

/**
 * `tool_image`: a stored tool-result image joins the tool card that produced it (or the
 * agent card whose subagent called the tool). Without a card it becomes its own row.
 */
export function applyToolImage(
  prev: TimelineItem[],
  ev: SessionEvent,
  p: Extract<EventPayload, { kind: "tool_image" }>
): TimelineItem[] {
  if (!p.file) return prev;
  const image: ToolImageRef = { file: p.file, width: p.width ?? null, height: p.height ?? null };
  const owner = findToolOwner(prev, p.tool_use_id);
  if (owner) {
    const card = prev[owner.index];
    if (card.kind !== "tool") return prev;
    const images = card.images ?? [];
    if (images.some((img) => img.file.id === image.file.id)) return prev;
    return replaceAt(prev, owner.index, { ...card, images: [...images, image] });
  }
  const id = `img-${ev.seq}-${p.file.id}`;
  if (prev.some((it) => it.id === id)) return prev;
  return [...prev, { id, kind: "tool_images", images: [image] }];
}

/**
 * `task_list_updated`: one checklist card per turn (since the last user message) that
 * updates in place. An emptied list keeps showing the turn's last non-empty state.
 */
export function applyTaskList(
  prev: TimelineItem[],
  ev: SessionEvent,
  p: Extract<EventPayload, { kind: "task_list_updated" }>
): TimelineItem[] {
  const items = p.items ?? [];
  for (let i = prev.length - 1; i >= 0; i--) {
    const it = prev[i];
    if (it.kind === "user") break;
    if (it.kind === "task_list") {
      if (!items.length) return prev;
      return replaceAt(prev, i, { ...it, items });
    }
  }
  if (!items.length) return prev;
  return [...prev, { id: `tl-${ev.seq}`, kind: "task_list", items }];
}

/** Newest tool-result image in the timeline (tool cards, agent cards, image rows). */
export function latestToolImage(items: TimelineItem[]): ToolImageRef | null {
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    const images = it.kind === "tool" ? it.images : it.kind === "tool_images" ? it.images : null;
    if (images?.length) return images[images.length - 1];
  }
  return null;
}
