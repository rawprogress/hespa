// Wire types are generated from `hespa-proto` (scripts/gen-ts-types.sh) into ./proto/.
// This file re-exports them and adds Web-PWA-only types.
import type {
  Attachment,
  ChannelKind,
  DeliverableFile,
  GoalStatus,
  PendingPermission,
  PlaybookGuideSummary,
  PlaybookObservationSummary,
  PlaybookSearchHit,
  PlaybookSummary,
  SessionStatus,
  TaskListItem,
  TaskUsage,
  TurnUsage,
} from "./proto/proto.gen";

export type * from "./proto/proto.gen";

export interface PendingAttachment {
  id: string;
  name: string;
  media_type: string;
  size_bytes: number;
  kind: "image" | "file";
  previewUrl?: string;
  path?: string;
  uploading: boolean;
  error?: string;
}

/** A prompt the engine withdrew before it was answered (`permission_cancelled`). */
export interface WithdrawnPermission extends PendingPermission {
  reason: string;
}

/** A stored tool-result image, served on `/deliverables/{file.id}`. */
export interface ToolImageRef {
  file: DeliverableFile;
  width: number | null;
  height: number | null;
}

/** Engine task metadata attached to an `Agent`/`Task` tool card (from `task_started`/`task_finished`). */
export interface AgentTaskMeta {
  task_id: string;
  task_type: string;
  description: string;
  subagent_type: string | null;
  is_backgrounded: boolean;
  /** Unix ms of the `task_started` event. */
  started_at_ms: number | null;
  finished: {
    status: string;
    summary: string;
    output_file: string | null;
    usage: TaskUsage;
    finished_at_ms: number | null;
  } | null;
}

/** One step performed inside a subagent, nested under its `Agent` tool card. */
export type SubagentStep =
  | { id: string; kind: "thinking"; text: string; duration_ms?: number | null }
  | { id: string; kind: "assistant"; text: string }
  | {
      id: string;
      kind: "tool";
      tool_use_id: string;
      tool_name: string;
      input: unknown;
      result: string | null;
      is_error: boolean;
    };

export interface ToolTimelineItem {
  id: string;
  kind: "tool";
  tool_use_id: string;
  tool_name: string;
  input: unknown;
  result: string | null;
  is_error: boolean;
  /** Subagent steps (only for `Agent`/`Task` tool calls). */
  steps?: SubagentStep[];
  /** Engine task behind this tool call (only for `Agent`/`Task` tool calls). */
  task?: AgentTaskMeta | null;
  /** Images returned by this tool (or, for agent cards, by the subagent's tools). */
  images?: ToolImageRef[];
}

/** Compact status row for a non-agent engine task (background shell, Monitor, unknown kinds). */
export interface TaskTimelineItem {
  id: string;
  kind: "task";
  phase: "started" | "finished";
  task_id: string;
  tool_use_id: string | null;
  task_type: string;
  description: string;
  subagent_type: string | null;
  is_backgrounded: boolean;
  /** Final status once the task finished (`completed`, `failed`, `killed`, …). */
  status: string | null;
  summary: string;
  output_file: string | null;
  usage: TaskUsage | null;
  started_at_ms: number | null;
  finished_at_ms: number | null;
}

export type TimelineItem =
  | { id: string; kind: "user"; seq: number; text: string; attachments: Attachment[]; ts?: string }
  | { id: string; kind: "thinking"; text: string; duration_ms?: number | null }
  | { id: string; kind: "assistant"; seq: number; text: string }
  | ToolTimelineItem
  | { id: string; kind: "notice"; text: string; err: boolean }
  | TaskTimelineItem
  | {
      id: string;
      kind: "goal_divider";
      status: GoalStatus;
      turns_used: number;
      max_turns: number;
      detail: string;
    }
  | {
      id: string;
      kind: "loop_divider";
      tick: number;
      max_ticks: number;
      detail: string;
    }
  | { id: string; kind: "deliverables"; files: DeliverableFile[] }
  | {
      id: string;
      kind: "compact_divider";
      trigger: string;
      pre_tokens: number | null;
      post_tokens: number | null;
    }
  | { id: string; kind: "task_list"; items: TaskListItem[] }
  | { id: string; kind: "tool_images"; images: ToolImageRef[] }
  | { id: string; kind: "turn_meta"; usage: TurnUsage };

export type ActiveView =
  | "chat"
  | "kanban"
  | "playbooks"
  | "memory"
  | "jobs"
  | "hooks"
  | "library"
  | "knowledge"
  | "audit"
  | "quota"
  | "needs_you"
  | "mission_control";

export interface PlaybookDetailData {
  summary: PlaybookSummary;
  handbook_md: string;
  guides: PlaybookGuideSummary[];
  observations: PlaybookObservationSummary[];
  queue_lines: string[];
}

export interface PlaybookConsultData {
  playbook: string;
  question: string;
  answer: string;
  citations: PlaybookSearchHit[];
}

export interface BtwState {
  question: string;
  answer: string;
  loading: boolean;
  error: string | null;
}

export interface ActiveRemote {
  hostName: string;
  botId: string;
  botName: string;
  sessionId: string | null;
  sessionTitle: string | null;
  status: SessionStatus;
}

export interface ToastNotice {
  id: string;
  text: string;
  ok: boolean;
  actionLabel?: string;
  onAction?: () => void;
}

export interface ConfirmActionState {
  title: string;
  description: string;
  confirmLabel?: string;
  destructive?: boolean;
  onConfirm: () => void;
}

// ============================================================================
// v0.4.0 Competitive Upgrades: Sandbox, Mesh Auth, Pairing, Portable Skills,
// Job Scratchpad & Kanban CI Completion Contracts
// ============================================================================

export interface JustUpdated {
  from_version: string;
  to_version: string;
  release_notes?: string | null;
  release_url?: string | null;
}

/** `GET /auth/status`. */
export interface AuthStatus {
  auth_required: boolean;
  authenticated: boolean;
  method: "session" | "token" | "loopback" | null;
  session: { id: string; label: string; expires_at: string } | null;
}

// ---------------------------------------------------------------------------
// "What needs me?" cockpit (mirrors `hespa_proto::cockpit`)
// ---------------------------------------------------------------------------

export type MissionOrigin = "chat" | "job" | "kanban" | "goal" | "loop" | "room";

/** Every channel, in display order (mirrors `ChannelKind::ALL`). */
export const CHANNEL_KINDS: ChannelKind[] = [
  "telegram",
  "discord",
  "slack",
  "matrix",
  "signal",
  "email",
];
