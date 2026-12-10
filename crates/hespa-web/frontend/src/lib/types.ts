export type EngineKind = "claude_code" | "codex" | "gemini" | "antigravity" | "acp";

/** How an `acp` bot launches its Agent Client Protocol agent: a built-in preset or a command line. */
export interface AcpAgentConfig {
  /** Built-in preset name (`gemini`, `agy`, `opencode`, `goose`). */
  preset?: string | null;
  /** Agent binary (name on PATH or absolute path); empty when a preset is used. */
  command?: string;
  /** Arguments that start ACP stdio mode (e.g. `["acp"]`). */
  args?: string[];
  /** Extra environment variables for the agent process. */
  env?: Record<string, string>;
}

/** A built-in ACP agent preset and whether its binary (with ACP support) was found on PATH. */
export interface AcpPresetInfo {
  name: string;
  display_name: string;
  command: string;
  args: string[];
  available: boolean;
  version?: string | null;
}
export type ReasoningEffort = "default" | "low" | "medium" | "high" | "xhigh" | "max";
export type PermissionMode =
  | "bypassPermissions"
  | "acceptEdits"
  | "plan"
  | "manual"
  | "dontAsk"
  | "auto";
export type SessionKind = "main" | "thread";
export type SessionStatus = "idle" | "running" | "waiting_permission" | "done" | "error";
export type InboxMode = "queue" | "steer";
export type GoalStatus = "active" | "paused" | "achieved" | "failed" | "cancelled";
export type LoopStatus = "active" | "paused" | "completed" | "stopped";
export type KanbanStatus =
  /** Part of an epic plan waiting for approval; never dispatched until approved. */
  | "planned"
  | "todo"
  | "ready"
  | "running"
  | "review"
  | "awaiting_ci"
  | "blocked"
  | "done"
  | "archived";
export type EpistemicState = "confirmed" | "inferred";
export type JobKind = "cron" | "every" | "at" | "heartbeat" | "webhook" | "file_watch";
export type JobTarget = "main" | "thread";
export type QuotaPolicy = "run" | "skip_when_high";
export type JobAction =
  | { kind: "bot_prompt" }
  | { kind: "evolve_layer_a" }
  | { kind: "evolve_layer_b"; campaign_id: string }
  | { kind: "backup"; dest_dir?: string | null; keep_last?: number | null }
  | { kind: "playbook_queue"; playbook: string }
  | { kind: "epic_report"; board?: string | null }
  | { kind: "reminder" }
  | { kind: "digest"; summarize?: boolean };
export type JobDelivery =
  | "silent"
  | "inbox_on_output"
  | "inbox_always"
  | "channel_push"
  | "digest";
/**
 * One job delivery target (`hespa_proto::DeliveryTarget`), serialized as a string:
 * `inbox`, `ntfy`, `telegram[:<chat_id>]`, `discord[:<channel_id>]`, `slack[:<channel_id>]`.
 */
export type DeliveryTarget = string;
export type JobRunOutcome =
  | "running"
  | "succeeded"
  | "nothing_to_do"
  | "skipped_pre_check"
  | "skipped_quota"
  | "skipped_active_hours"
  | "skipped_idle_guard"
  | "failed";
export type ProposalStatus = "pending" | "approved" | "rejected";
export type LibraryItemKind = "skill" | "mcp";
export type WorktreeActionKind = "diff" | "merge" | "rebase_merge" | "create_pr" | "discard";

export interface WorktreeDiffFile {
  path: string;
  status: string;
  additions: number;
  deletions: number;
  patch: string;
}

export interface DiffReviewComment {
  file: string;
  line: number | null;
  body: string;
}
export type ExportFormat = "markdown" | "json" | "html";
export type HandoffTarget = "telegram" | "discord";
export type HookEvent =
  | "turn_start"
  | "turn_end"
  | "tool_pre"
  | "tool_post"
  | "memory_write"
  | "kanban_done"
  | "goal_achieved";
export type DeliverableKind = "image" | "document" | "data" | "archive" | "audio" | "video";

export interface AuthMode {
  kind: "subscription" | "api_key" | "custom_endpoint";
  env_var?: string;
  base_url?: string;
  api_key_env?: string;
}

export interface Bot {
  id: string;
  name: string;
  engine: EngineKind;
  model: string | null;
  effort: ReasoningEffort;
  auth_mode?: AuthMode;
  workspace_path: string;
  persona: string;
  permissions: PermissionMode;
  created_at: string;
  /** ACP agent launch settings (only for `engine: "acp"`). */
  acp?: AcpAgentConfig | null;
}

export interface Session {
  id: string;
  bot_id: string;
  kind: SessionKind;
  engine_session_id: string;
  title: string;
  status: SessionStatus;
  parent_id: string | null;
  worktree_path: string | null;
  unread_count: number;
  pinned?: boolean;
  archived?: boolean;
  /** Latest engine context-window fill (absent while unknown). */
  context?: ContextUsage | null;
  /** Autopilot: the unattended run waits (e.g. for an engine rate-limit reset). */
  parked?: SessionPark | null;
  last_seq: number;
  created_at: string;
  updated_at: string;
}

/** Why an unattended run is parked and when it resumes on its own. */
export interface SessionPark {
  kind: "rate_limit";
  /** RFC 3339 UTC instant at which the autopilot resumes the run. */
  until: string;
  reason: string;
}

/** A shell quality gate from `.hespa.toml` (`[[gates]]` / `default_gates`). */
export interface QualityGate {
  cmd: string;
  timeout_secs?: number | null;
  /** `turn` runs after every goal turn; `final` only when completion is declared. */
  stage?: "turn" | "final";
}

/** How full a session's engine context window is. */
export interface ContextUsage {
  used_tokens: number;
  /** Effective window size; `0` when unknown. */
  window_tokens: number;
}

export type Attachment =
  | {
      kind: "image";
      path: string;
      media_type: string;
      filename?: string;
      size_bytes?: number;
      previewUrl?: string;
    }
  | {
      kind: "file";
      path: string;
      filename: string;
      media_type: string;
      size_bytes: number;
      previewUrl?: string;
    };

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

export interface TurnUsage {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_creation_tokens: number;
  thinking_tokens: number;
  cost_usd: number;
  duration_ms: number;
  context?: ContextUsage | null;
}

/** Resource usage of an engine task, as far as the engine reports it. */
export interface TaskUsage {
  total_tokens: number | null;
  tool_uses: number | null;
  duration_ms: number | null;
}

/** A running engine background task as reported in `background_tasks_changed`. */
export interface BackgroundTaskInfo {
  task_id: string;
  task_type: string;
  description: string;
  subagent_type: string | null;
  start_time_ms: number | null;
}

export interface RateLimitStatus {
  status: string;
  rate_limit_type: string | null;
  utilization: number | null;
  resets_at: number | null;
}

export interface SlashCommandInfo {
  name: string;
  description: string;
  argument_hint: string;
}

export interface DeliverableFile {
  id: string;
  path: string;
  filename: string;
  kind: DeliverableKind;
  mime_type: string;
  size_bytes: number;
}

export interface PendingPermission {
  request_id: string;
  session_id: string;
  tool_use_id: string | null;
  tool_name: string;
  description: string | null;
  input: unknown;
  /** Engine-suggested updates an "always allow" answer applies (Claude Code
   * `permission_suggestions`); omitted when the engine offers none. */
  suggestions?: unknown[];
  created_at: string;
}

/** A prompt the engine withdrew before it was answered (`permission_cancelled`). */
export interface WithdrawnPermission extends PendingPermission {
  reason: string;
}

export type PermissionBehavior =
  | { kind: "allow_once" }
  | { kind: "allow_always" }
  | { kind: "reject"; reason: string | null };

export type EventPayload =
  | {
      kind: "user_message";
      delivery_id: string;
      text: string;
      attachments?: Attachment[];
      /** The daemon handed this message to the running turn (steer mode). */
      steered?: boolean;
    }
  | { kind: "text_delta"; text: string }
  | { kind: "thinking_delta"; text: string }
  | { kind: "assistant_thinking"; text: string; duration_ms?: number | null }
  | { kind: "assistant_text"; text: string; thinking_duration_ms?: number | null }
  | { kind: "tool_call"; tool_use_id: string; tool_name: string; input: unknown }
  | { kind: "tool_result"; tool_use_id: string; content: string; is_error: boolean }
  | {
      kind: "permission_request";
      request_id: string;
      tool_use_id?: string | null;
      tool_name: string;
      description?: string | null;
      input: unknown;
      suggestions?: unknown[];
    }
  | { kind: "permission_decision"; request_id: string; behavior: PermissionBehavior }
  | { kind: "permission_cancelled"; request_id: string; reason?: string }
  | {
      kind: "session_init";
      model: string;
      claude_code_version: string;
      permission_mode: string;
      api_key_source: string;
      tools: string[];
      mcp_servers: string[];
      slash_commands?: SlashCommandInfo[];
    }
  | { kind: "rate_limit"; info: RateLimitStatus }
  | { kind: "background_tasks_changed"; active_count: number; tasks?: BackgroundTaskInfo[] }
  | { kind: "subagent_activity"; parent_tool_use_id: string; event: EventPayload }
  | {
      kind: "task_started";
      task_id: string;
      tool_use_id: string | null;
      task_type: string;
      description: string;
      subagent_type: string | null;
      is_backgrounded: boolean;
    }
  | {
      kind: "task_progress";
      task_id: string;
      tool_use_id: string | null;
      description: string;
      last_tool_name: string | null;
      usage: TaskUsage;
    }
  | {
      kind: "task_finished";
      task_id: string;
      tool_use_id: string | null;
      status: string;
      summary: string;
      output_file: string | null;
      usage: TaskUsage;
    }
  | { kind: "turn_complete"; usage: TurnUsage; is_error: boolean; result_text?: string | null }
  | { kind: "error"; message: string }
  | { kind: "system_notice"; message: string }
  | {
      kind: "goal_status_changed";
      status: GoalStatus;
      turns_used: number;
      max_turns: number;
      detail?: string;
    }
  | { kind: "loop_tick"; tick: number; max_ticks: number; detail?: string }
  | { kind: "deliverables"; files: DeliverableFile[] }
  | { kind: "context_usage"; usage: ContextUsage }
  | {
      kind: "context_compacted";
      trigger: string;
      pre_tokens?: number | null;
      post_tokens?: number | null;
    }
  | { kind: "task_list_updated"; items: TaskListItem[] }
  | {
      kind: "tool_image";
      tool_use_id: string;
      media_type: string;
      width?: number | null;
      height?: number | null;
      size_bytes?: number;
      file?: DeliverableFile | null;
    };

export type TaskListStatus = "pending" | "in_progress" | "completed";

/** One entry of the engine checklist (Claude Code TodoWrite/TaskCreate, Codex plan). */
export interface TaskListItem {
  content: string;
  status: TaskListStatus;
  active_form?: string | null;
}

/** A stored tool-result image, served on `/deliverables/{file.id}`. */
export interface ToolImageRef {
  file: DeliverableFile;
  width: number | null;
  height: number | null;
}

export interface SessionEvent {
  seq: number;
  session_id: string;
  ts: string;
  payload: EventPayload;
}

export interface GoalContract {
  verification?: string | null;
  constraints?: string | null;
  boundaries?: string | null;
  stop_when?: string | null;
}

export interface SessionGoal {
  id: string;
  session_id: string;
  objective: string;
  contract: GoalContract;
  subgoals: string[];
  quality_gates: string[];
  /** Repository gates with per-gate timeout and stage (from `.hespa.toml`). */
  staged_gates?: QualityGate[];
  max_turns: number;
  turns_used: number;
  status: GoalStatus;
  last_gate_summary: string | null;
  created_at: string;
  updated_at: string;
}

export interface SessionLoop {
  id: string;
  session_id: string;
  prompt: string;
  interval_secs: number | null;
  current_delay_secs: number;
  max_ticks: number;
  ticks_fired: number;
  next_run_at: string;
  status: LoopStatus;
  last_reply_hash: string | null;
  created_at: string;
  updated_at: string;
}

export type KanbanWorkspaceMode =
  | { kind: "bot_cwd" }
  | { kind: "worktree" }
  | { kind: "dir"; path: string };

export interface KanbanTask {
  id: string;
  board: string;
  title: string;
  body: string;
  status: KanbanStatus;
  assignee_bot_id: string | null;
  reviewer_bot_id: string | null;
  workspace_mode: KanbanWorkspaceMode;
  worktree_path: string | null;
  session_id: string | null;
  pr_url: string | null;
  goal_mode: boolean;
  quality_gate_cmd: string | null;
  parent_ids: string[];
  artifacts: string[];
  retries: number;
  max_retries: number;
  last_error: string | null;
  /** Ship pipeline state; absent on daemons without the ship pipeline. */
  ship?: Partial<KanbanShipState> | null;
  created_at: string;
  updated_at: string;
}

/** How an approved task leaves the board (`.hespa.toml` `ship`, per-board override). */
export type KanbanShipMode = "none" | "pr";
export type KanbanCiState = "unknown" | "pending" | "passing" | "failing";
export type KanbanMergeState = "none" | "queued" | "auto_armed" | "merged" | "failed";
export type KanbanReviewVerdict = "approve" | "changes";

/** Ship pipeline bookkeeping (pull request, remote CI, review rounds, merge queue). */
export interface KanbanShipState {
  pr_number: number | null;
  base_branch: string | null;
  head_sha: string | null;
  ci: KanbanCiState;
  failing_checks: string[];
  pending_checks: string[];
  fix_dispatched_sha: string | null;
  ci_fix_rounds: number;
  review_rounds: number;
  merge: KanbanMergeState;
  checked_at: string | null;
  note: string | null;
  /** Worktree branch of the task (`hespa/<slug>-<id>`), recorded at launch. */
  branch?: string | null;
  /** Parent task whose (not yet merged) branch this task is stacked on. */
  stack_parent?: string | null;
  /** Parent branch commit this task's branch was created from / last rebased onto. */
  stack_fork_sha?: string | null;
  /** A conflict-resolver turn is running in the coder's session. */
  resolving?: boolean;
  /** Conflict-resolver turns dispatched so far. */
  conflict_rounds?: number;
}

/** Per-board ship overrides; `null` inherits from the repo `.hespa.toml` / defaults. */
export interface KanbanBoardSettings {
  board: string;
  ship: KanbanShipMode | null;
  auto_merge: boolean | null;
  draft: boolean | null;
  labels: string[] | null;
  /** `0` = never escalate. */
  max_review_rounds: number | null;
  /** `0` = never escalate. */
  max_ci_fix_rounds: number | null;
  /** Start planned tasks right away instead of waiting for plan approval. */
  auto_approve_plan?: boolean | null;
  /** Conflict-resolver turns before a rebase conflict escalates (default 2, `0` = never). */
  max_conflict_rounds?: number | null;
}

/** Lifecycle of an epic plan (a DAG of `planned` tasks on one board). */
export type KanbanPlanStatus = "drafting" | "pending" | "approved" | "rejected";

/** An epic plan: the architect's DAG for one board, gated by operator approval. */
export interface KanbanPlan {
  board: string;
  status: KanbanPlanStatus;
  /** Session that writes the plan (the architect's epic thread), when known. */
  session_id?: string | null;
  /** Number of `planned` tasks on the board. */
  task_count: number;
  /** Operator feedback from the last rejection. */
  feedback?: string | null;
  created_at: string;
  updated_at: string;
}

export interface EpicReportItem {
  task_id: string;
  title: string;
  status: KanbanStatus;
  pr_url: string | null;
  ci: KanbanCiState;
  failing_checks: string[];
  merge: KanbanMergeState;
  review_rounds: number;
  ci_fix_rounds: number;
  attention: string | null;
}

/** Morning digest of one board/epic (`board: null` = all boards). */
export interface EpicReport {
  board: string | null;
  generated_at: string;
  counts: [KanbanStatus, number][];
  items: EpicReportItem[];
  markdown: string;
}

export interface KanbanComment {
  id: number;
  task_id: string;
  author: string;
  body: string;
  created_at: string;
}

export interface MemoryFact {
  id: string;
  bot_id: string | null;
  subject: string;
  predicate: string;
  object: string;
  valid_from: string;
  valid_until: string | null;
  observed_at: string;
  source_session_id: string | null;
  source_seq: number | null;
  epistemic: EpistemicState;
  base_salience: number;
  access_count: number;
  superseded_by: string | null;
  invalidation_reason: string | null;
}

export interface RecalledFact {
  fact: MemoryFact;
  score: number;
  activation: number;
  hop_distance: number;
}

export interface MemoryStats {
  active_facts: number;
  invalidated_facts: number;
  confirmed_facts: number;
  inferred_facts: number;
  total_recalls: number;
}

export interface Room {
  id: string;
  name: string;
  bot_ids: string[];
  created_at: string;
  updated_at: string;
}

export interface RoomMessage {
  id: number;
  room_id: string;
  sender: string;
  sender_bot_id: string | null;
  text: string;
  ts: string;
}

export interface Checkpoint {
  id: string;
  session_id: string;
  seq: number;
  git_head: string;
  stash_ref: string | null;
  label: string;
  created_at: string;
}

export interface AuditEntry {
  id: number;
  ts: string;
  bot_id: string | null;
  session_id: string | null;
  kind: string;
  summary: string;
}

export interface JobRun {
  id: string;
  job_id: string;
  bot_id: string;
  trigger: string;
  outcome: JobRunOutcome;
  session_id: string | null;
  summary: string;
  started_at: string;
  finished_at: string | null;
  duration_ms: number | null;
}

export interface Job {
  id: string;
  bot_id: string;
  name: string;
  kind: JobKind;
  spec: string;
  prompt: string;
  target: JobTarget;
  active_hours: string | null;
  idle_only: boolean;
  pre_check_cmd: string | null;
  quota_policy: QuotaPolicy;
  action: JobAction;
  delivery: JobDelivery;
  use_local_tz: boolean;
  /** IANA time zone; overrides `use_local_tz` when set. */
  timezone?: string | null;
  /** Where output goes. Empty = Inbox (and, for `channel_push`, each bridge's Inbox targets). */
  deliver_to?: DeliveryTarget[];
  enabled: boolean;
  webhook_secret: string | null;
  next_run_at: string | null;
  last_run_at: string | null;
  created_at: string;
}

export interface CreateJobSpec {
  bot_id: string;
  name: string;
  kind: JobKind;
  spec: string;
  prompt: string;
  target?: JobTarget;
  active_hours?: string | null;
  idle_only?: boolean;
  pre_check_cmd?: string | null;
  quota_policy?: QuotaPolicy;
  action?: JobAction;
  delivery?: JobDelivery;
  use_local_tz?: boolean;
  timezone?: string | null;
  deliver_to?: DeliveryTarget[];
}

export interface UpdateJobSpec {
  name?: string;
  kind?: JobKind;
  spec?: string;
  prompt?: string;
  target?: JobTarget;
  active_hours?: string | null;
  idle_only?: boolean;
  pre_check_cmd?: string | null;
  quota_policy?: QuotaPolicy;
  action?: JobAction;
  delivery?: JobDelivery;
  use_local_tz?: boolean;
  /** `null` clears the time zone. */
  timezone?: string | null;
  deliver_to?: DeliveryTarget[];
  enabled?: boolean;
}

export interface PostfachItem {
  id: string;
  bot_id: string;
  session_id: string | null;
  title: string;
  summary: string;
  read: boolean;
  created_at: string;
}

export interface UserCoreProposal {
  id: string;
  bot_id: string;
  session_id: string | null;
  proposed_text: string;
  reason: string;
  status: ProposalStatus;
  created_at: string;
}

export interface KnowledgeDoc {
  name: string;
  content: string;
  updated_at: string;
}

export interface KnowledgeHit {
  name: string;
  snippet: string;
}

export interface LibraryItem {
  id: string;
  kind: LibraryItemKind;
  name: string;
  description: string;
  content: string;
  created_at: string;
}

/** Curated catalog recipe (well-known MCP server or skill). */
export interface CatalogRecipe {
  id: string;
  name: string;
  kind: LibraryItemKind;
  category: string;
  description: string;
  requires_bins: string[];
  requires_env: string[];
  optional_env: string[];
  install_hint: string;
  setup_hint: string;
  homepage: string;
  content: string;
}

/** Catalog recipe with live availability on the daemon host. */
export interface CatalogEntry {
  recipe: CatalogRecipe;
  missing_bins: string[];
  missing_env: string[];
  available: boolean;
  installed: boolean;
}

/** Ready-made routine from the onboarding recipe gallery. */
export interface GalleryRecipe {
  id: string;
  name: string;
  description: string;
  kind: JobKind;
  spec: string;
  prompt: string;
  pre_check_cmd?: string | null;
  delivery: JobDelivery;
  requires_bins: string[];
  schedule_label: string;
}

export interface GalleryEntry {
  recipe: GalleryRecipe;
  missing_bins: string[];
  available: boolean;
}

export interface HostNode {
  id: string;
  name: string;
  ws_url: string;
  tailscale_name: string | null;
  created_at: string;
}

export interface RemoteHostState {
  host: HostNode;
  connected: boolean;
  bots: Bot[];
}

export interface BotCostSummary {
  bot_id: string;
  bot_name: string;
  turns: number;
  cost_usd: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
}

export interface QuotaStats {
  utilization_pct: number | null;
  throttle_pct: number;
  total_cost_usd: number;
  cache_hit_ratio: number;
  bot_costs: BotCostSummary[];
}

export interface ContextRefSuggestion {
  token: string;
  label: string;
  kind: string;
}

export type HookAction =
  | {
      kind: "shell";
      command: string;
      timeout_secs: number;
      /** `tool_pre` only: let the tool call continue when the hook itself fails (default: deny). */
      fail_open?: boolean;
    }
  | { kind: "webhook"; url: string; secret_env?: string | null; timeout_secs: number };

export interface HookConfig {
  id: string;
  name: string;
  enabled: boolean;
  events: HookEvent[];
  action: HookAction;
}

export interface EngineModelInfo {
  id: string;
  display_name: string;
}

export interface EngineAvailability {
  engine: EngineKind;
  available: boolean;
  version: string | null;
  logged_in: boolean;
  models?: EngineModelInfo[];
  /** Built-in ACP presets with detection status (only on the `acp` entry). */
  acp_presets?: AcpPresetInfo[];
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
  | { id: string; kind: "user"; text: string; attachments: Attachment[]; ts?: string }
  | { id: string; kind: "thinking"; text: string; duration_ms?: number | null }
  | { id: string; kind: "assistant"; text: string }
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

export type PlaybookSourceKind =
  | "video"
  | "audio"
  | "document"
  | "web_article"
  | "image"
  | "codebase"
  | "text_file"
  | "session";

export interface PlaybookCapabilities {
  playbooks_dir: string;
  yt_dlp: boolean;
  ffmpeg: boolean;
  whisper_cli: boolean;
  pdftotext: boolean;
  pdftoppm: boolean;
  unzip: boolean;
  llm_configured: boolean;
  llm_model: string | null;
  llm_vision: boolean;
}

export interface PlaybookSummary {
  slug: string;
  observation_count: number;
  guide_count: number;
  queue_pending: number;
  top_tags: [string, number][];
  updated_at: string;
}

export interface PlaybookObservationSummary {
  slug: string;
  rel_path: string;
  title: string;
  creator: string;
  source_url: string;
  source_type: string;
  source_kind: PlaybookSourceKind;
  transcript_source: string;
  skill_level: string;
  duration: string;
  ingested_at: string;
  versions: string[];
  stack: string[];
  tags: string[];
  chapters_observed: number;
}

export interface PlaybookGuideSummary {
  slug: string;
  rel_path: string;
  title: string;
  updated_at: string;
}

export interface PlaybookDetailData {
  summary: PlaybookSummary;
  handbook_md: string;
  guides: PlaybookGuideSummary[];
  observations: PlaybookObservationSummary[];
  queue_lines: string[];
}

export interface PlaybookSearchHit {
  kind: string;
  slug: string;
  rel_path: string;
  title: string;
  obs_title: string;
  chapter_index: string;
  chapter_title: string;
  time_range: string;
  tags: string;
  versions: string;
  stack: string;
  skill_level: string;
  snippet: string;
  body: string | null;
  score: number;
}

export interface PlaybookIngestProgress {
  job_id: string;
  playbook: string;
  target: string;
  source_kind: PlaybookSourceKind;
  stage: string;
  chapter_current: number;
  chapter_total: number;
  message: string;
  output_path: string | null;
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

export interface SearchHit {
  session_id: string;
  bot_id: string;
  seq: number;
  ts: string;
  snippet: string;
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

export type SandboxMode = "off" | "docker" | "podman";

export interface BotSandboxConfig {
  bot_id: string;
  mode: SandboxMode;
  image: string | null;
  network_none: boolean;
}

export type ChannelKind = "telegram" | "discord" | "slack" | "matrix" | "signal" | "email";

/** Every channel, in display order (mirrors `ChannelKind::ALL`). */
export const CHANNEL_KINDS: ChannelKind[] = [
  "telegram",
  "discord",
  "slack",
  "matrix",
  "signal",
  "email",
];

/** Lifecycle state of one channel bridge. */
export type ChannelState = "not_configured" | "starting" | "connected" | "degraded" | "failed";

/** Live status of one channel bridge (`channel_statuses`). */
export interface ChannelStatus {
  channel: ChannelKind;
  state: ChannelState;
  /** Platform account the bridge runs as (bot username, MXID, Signal number, address). */
  account?: string | null;
  /** Last error, fallback in use, … */
  detail?: string | null;
  allowed_chats: number;
  routes: number;
  outbound_pending: number;
  last_inbound_at?: string | null;
  updated_at: string;
}

export interface ChannelPairingCode {
  code: string;
  channel: ChannelKind;
  external_id: string;
  display_name: string;
  created_at: string;
  expires_at: string;
}

export interface LibraryItemMeta {
  item_id: string;
  source_url: string | null;
  pinned_sha: string | null;
  requires_bins: string[];
  requires_env: string[];
  requires_os: string[];
  pinned: boolean;
  archived: boolean;
  use_count: number;
  last_used_at: string | null;
  eligible: boolean;
  missing_requirements: string[];
}

// ============================================================================
// Scientific Recursive Self-Improvement (Layer A: ACE/GEPA + Layer B: DGM/HGM)
// ============================================================================

export type FrictionKind =
  | "tool_error_recovery"
  | "gate_failure_recovery"
  | "repeated_tool_error"
  | "user_correction";

export interface FrictionEpisode {
  id: string;
  bot_id: string;
  session_id: string;
  kind: FrictionKind;
  fingerprint: string;
  tool_name: string | null;
  error_summary: string;
  recovery_summary: string;
  occurrences: number;
  mined_at: string;
  consumed: boolean;
}

export type EvolutionArtifactKind = "skill" | "context_delta" | "memory_fact";

export type EvolutionCandidateStatus =
  | "candidate"
  | "verified"
  | "active"
  | "retired"
  | "rejected";

export type ParetoStatus = "unmeasured" | "frontier" | "dominated" | "regressed";

export interface EvolutionCandidate {
  id: string;
  bot_id: string;
  parent_candidate_id: string | null;
  artifact_kind: EvolutionArtifactKind;
  title: string;
  content: string;
  hypothesis: string;
  evidence_summary: string;
  source_session_id: string | null;
  status: EvolutionCandidateStatus;
  pareto_status: ParetoStatus;
  library_item_id: string | null;
  uses: number;
  clean_turns: number;
  error_turns: number;
  avg_retries: number;
  created_at: string;
  updated_at: string;
}

export type EvolutionCampaignStatus = "idle" | "running" | "paused" | "completed";

export type EvolutionVariantStatus =
  | "pending"
  | "running"
  | "passed"
  | "failed"
  | "rejected_reward_hack"
  | "promoted"
  | "discarded";

export interface EvolutionCampaign {
  id: string;
  name: string;
  bot_id: string;
  repo_path: string;
  objective: string;
  eval_cmd: string;
  protected_paths: string[];
  max_generations: number;
  current_generation: number;
  status: EvolutionCampaignStatus;
  created_at: string;
  updated_at: string;
}

export interface CreateEvolutionCampaignSpec {
  name: string;
  bot_id: string;
  repo_path?: string | null;
  objective: string;
  eval_cmd: string;
  protected_paths?: string[];
  max_generations?: number;
}

export interface EvolutionVariant {
  id: string;
  campaign_id: string;
  parent_variant_id: string | null;
  generation: number;
  branch_name: string;
  worktree_path: string;
  commit_sha: string | null;
  hypothesis: string;
  diff_summary: string;
  eval_passed: boolean;
  score: number;
  duration_ms: number;
  pareto_frontier: boolean;
  cmp_score: number;
  status: EvolutionVariantStatus;
  eval_output: string;
  created_at: string;
}

export interface EvolutionSummary {
  open_episodes: number;
  pending_candidates: number;
  active_skills: number;
  retired_skills: number;
  campaigns_count: number;
  passed_variants: number;
  frontier_variants: number;
}

export type ClientFrame =
  | {
      type: "answer_question";
      session_id: string;
      request_id: string;
      answers: Record<string, string>;
    }
  | {
      type: "remote_answer_question";
      host_name: string;
      session_id: string;
      request_id: string;
      answers: Record<string, string>;
    }
  | { type: "clear_session"; session_id: string }
  | { type: "rename_session"; session_id: string; title: string }
  | { type: "pin_session"; session_id: string; pinned: boolean }
  | { type: "archive_session"; session_id: string; archived: boolean }
  | { type: "delete_session"; session_id: string }
  | {
      type: "set_bot_sandbox";
      bot_id: string;
      mode: SandboxMode;
      image?: string | null;
      network_none?: boolean;
    }
  | { type: "list_bot_sandboxes" }
  | { type: "list_config_issues" }
  | {
      type: "set_host_auth";
      host_id: string;
      auth_token_env?: string | null;
    }
  | { type: "list_pairing_codes" }
  | { type: "list_channels" }
  | {
      type: "create_pairing_code";
      channel: ChannelKind;
      external_id: string;
      display_name?: string;
    }
  | { type: "approve_pairing_code"; code: string }
  | { type: "reject_pairing_code"; code: string }
  | {
      type: "install_library_skill";
      source_url: string;
      pinned_sha?: string | null;
    }
  | {
      type: "curate_library_item";
      item_id: string;
      pinned?: boolean | null;
      archived?: boolean | null;
    }
  | { type: "list_library_meta" }
  | { type: "list_catalog" }
  | { type: "add_catalog_recipe"; recipe_id: string }
  | { type: "create_job"; spec: CreateJobSpec }
  | { type: "update_job"; job_id: string; spec: UpdateJobSpec }
  | { type: "run_job_now"; job_id: string }
  | { type: "list_job_runs"; job_id?: string | null; limit?: number }
  | { type: "get_job_scratch"; job_id: string }
  | { type: "update_job_scratch"; job_id: string; scratch: string }
  | {
      type: "set_kanban_contract";
      task_id: string;
      completion_contract?: string | null;
    }
  | { type: "list_kanban_contracts" }
  | {
      type: "kanban_review_verdict";
      task_id: string;
      verdict: KanbanReviewVerdict;
      findings: string[];
      summary?: string | null;
    }
  | { type: "ship_kanban_task"; task_id: string }
  | { type: "recheck_kanban_ci"; task_id: string }
  | { type: "merge_kanban_task"; task_id: string }
  | { type: "get_kanban_board_settings"; board: string }
  | { type: "set_kanban_board_settings"; settings: KanbanBoardSettings }
  | { type: "get_epic_report"; board?: string | null }
  | { type: "list_kanban_plans" }
  | { type: "approve_kanban_plan"; board: string }
  | { type: "reject_kanban_plan"; board: string; feedback?: string | null }
  | {
      type: "reply_kanban_task";
      task_id: string;
      message: string;
      resume?: boolean;
    }
  | { type: "list_evolution" }
  | { type: "mine_friction"; bot_id?: string | null }
  | { type: "evolve_bot"; bot_id: string }
  | { type: "promote_evolution_candidate"; candidate_id: string }
  | { type: "reject_evolution_candidate"; candidate_id: string }
  | { type: "rollback_evolution_candidate"; candidate_id: string }
  | { type: "create_evolution_campaign"; spec: CreateEvolutionCampaignSpec }
  | { type: "step_evolution_campaign"; campaign_id: string }
  | { type: "delete_evolution_campaign"; campaign_id: string }
  | { type: "discard_evolution_variant"; variant_id: string }
  | { type: "get_auto_confirm" }
  | { type: "set_auto_confirm"; memory: boolean; evolution: boolean }
  | { type: "check_for_update" }
  | { type: "apply_update" }
  | { type: "set_auto_update"; enabled: boolean }
  | { type: "ack_update_notes" }
  | { type: "create_pairing"; ttl_secs?: number | null }
  | { type: "list_web_sessions" }
  | { type: "revoke_web_session"; id: string }
  | { type: "send_test_notification" }
  | { type: "list_needs_you"; include_remote: boolean }
  | { type: "needs_you_act"; item_id: string; host?: string | null; action: NeedsYouAction }
  | { type: "list_running" }
  | { type: "park_act"; session_id: string; action: ParkAction };

export type ServerFrame =
  | { type: "bot_sandboxes"; sandboxes: BotSandboxConfig[] }
  | { type: "host_auth_updated"; host_id: string; auth_token_env: string | null }
  | { type: "pairing_codes"; codes: ChannelPairingCode[] }
  | { type: "channel_statuses"; channels: ChannelStatus[] }
  | {
      type: "pairing_resolved";
      code: string;
      approved: boolean;
      channel: ChannelKind;
      external_id: string;
      /** True when the daemon saved the approved id to the config.toml allowlist. */
      persisted?: boolean;
      /** Why the approved id could not be saved to config.toml. */
      persist_error?: string | null;
    }
  | { type: "library_meta"; items: LibraryItemMeta[] }
  | { type: "catalog"; entries: CatalogEntry[]; gallery: GalleryEntry[] }
  | { type: "job_runs"; job_id?: string | null; runs: JobRun[] }
  | { type: "job_run_updated"; run: JobRun }
  | { type: "job_scratch"; job_id: string; scratch: string }
  | { type: "kanban_contracts"; contracts: [string, string][] }
  | { type: "kanban_board_settings"; settings: KanbanBoardSettings }
  | { type: "epic_report"; report: EpicReport }
  | { type: "kanban_plans"; plans: KanbanPlan[] }
  | {
      type: "evolution_snapshot";
      episodes: FrictionEpisode[];
      candidates: EvolutionCandidate[];
      campaigns: EvolutionCampaign[];
      variants: EvolutionVariant[];
      summary: EvolutionSummary;
    }
  | { type: "evolution_candidate_updated"; candidate: EvolutionCandidate }
  | { type: "evolution_variant_updated"; variant: EvolutionVariant }
  | { type: "evolution_summary_updated"; summary: EvolutionSummary }
  | { type: "auto_confirm_settings"; memory: boolean; evolution: boolean }
  | { type: "session_deleted"; bot_id: string; session_id: string }
  | { type: "update_status"; status: UpdateStatus }
  | { type: "pairing_created"; pairing: PairingInfo }
  | { type: "web_sessions"; sessions: WebSessionInfo[]; notify?: RemoteNotifyStatus }
  | { type: "test_notification_sent"; channels: string[] }
  | { type: "needs_you"; snapshot: NeedsYouSnapshot }
  | { type: "needs_you_updated"; snapshot: NeedsYouSnapshot }
  | { type: "needs_you_acted"; item_id: string; host?: string | null; detail?: string }
  | { type: "mission_control"; snapshot: MissionSnapshot }
  | { type: "park_acted"; session_id: string; action: ParkAction; detail?: string };

// ---------------------------------------------------------------------------
// Self-update
// ---------------------------------------------------------------------------

export type UpdatePhase =
  | "disabled"
  | "idle"
  | "checking"
  | "up_to_date"
  | "available"
  | "downloading"
  | "ready"
  | "waiting_for_idle"
  | "applying"
  | "error";

export type InstallMethod = "standalone" | "cargo" | "homebrew" | "dev" | "read_only";

export interface JustUpdated {
  from_version: string;
  to_version: string;
  release_notes?: string | null;
  release_url?: string | null;
}

export interface UpdateStatus {
  current_version: string;
  latest_version?: string | null;
  phase: UpdatePhase;
  install_method: InstallMethod;
  auto_update: boolean;
  can_self_update: boolean;
  manual_command?: string | null;
  /** Markdown release notes of `latest_version`. */
  release_notes?: string | null;
  release_url?: string | null;
  last_checked_at?: string | null;
  error?: string | null;
  just_updated?: JustUpdated | null;
}

// ---------------------------------------------------------------------------
// Remote access (Web PWA devices, pairing, phone notifications)
// ---------------------------------------------------------------------------

export type WebSessionOrigin = "token" | "pairing";

/** One signed-in browser (`hespa_proto::WebSessionInfo`); never carries the secret. */
export interface WebSessionInfo {
  id: string;
  label: string;
  origin?: WebSessionOrigin;
  created_at: string;
  last_seen_at: string;
  expires_at: string;
  push_subscriptions?: number;
}

export type ReachableUrlSource = "configured" | "tailscale" | "lan" | "bind" | "loopback";

/** One-time pairing code with its URL and QR modules (`hespa_proto::PairingInfo`). */
export interface PairingInfo {
  code: string;
  url: string;
  base_url: string;
  source?: ReachableUrlSource;
  expires_at: string;
  /** QR modules, one string per row, `'1'` = dark; no quiet zone. */
  qr?: string[];
  warnings?: string[];
}

/** Phone notification state (`hespa_proto::RemoteNotifyStatus`). */
export interface RemoteNotifyStatus {
  web_push?: boolean;
  push_subscriptions?: number;
  ntfy?: boolean;
  quiet_hours?: string | null;
  quiet_now?: boolean;
  base_url?: string | null;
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

export type NeedsYouKind =
  | "permission"
  | "question"
  | "plan_review"
  | "gate_failed"
  | "kanban_blocked"
  | "goal_paused"
  | "job_failed"
  | "dead_letter"
  | "kanban_review"
  | "kanban_plan"
  | "proposal"
  | "inbox_item"
  | "run_stalled"
  | "resume_exhausted";

export type NeedsYouUrgency = "high" | "normal" | "low";

export type NeedsYouActionKind =
  | "allow"
  | "allow_always"
  | "deny"
  | "answer"
  | "approve"
  | "reject"
  | "resume"
  | "reply"
  | "ack";

export type NeedsYouAction =
  | { kind: "allow" }
  | { kind: "allow_always" }
  | { kind: "deny"; reason?: string }
  | { kind: "answer"; answers: Record<string, string> }
  | { kind: "approve"; auto_accept?: boolean }
  | { kind: "reject"; reason?: string }
  | { kind: "resume" }
  | { kind: "reply"; message: string }
  | { kind: "ack" };

export interface NeedsYouItem {
  /** Stable key (`perm:<session>:<request>`, `inbox:<id>`, `kanban:<id>`, `plan:<board>`, …). */
  id: string;
  kind: NeedsYouKind;
  urgency: NeedsYouUrgency;
  /** Peer host the item lives on (absent = this daemon). */
  host?: string | null;
  bot_id?: string | null;
  bot_name: string;
  session_id?: string | null;
  session_title?: string | null;
  title: string;
  detail: string;
  /** When the item started waiting. */
  created_at: string;
  /** Supported actions, in display order. */
  actions: NeedsYouActionKind[];
  /** Full prompt for permission / question / plan items. */
  permission?: PendingPermission | null;
  task_id?: string | null;
  /** Related link (pull request URL). */
  url?: string | null;
}

export interface NeedsYouHostStatus {
  name: string;
  connected: boolean;
  count: number;
  error?: string | null;
}

export interface NeedsYouSnapshot {
  items: NeedsYouItem[];
  hosts: NeedsYouHostStatus[];
  truncated: number;
  generated_at: string;
}

export type MissionOrigin = "chat" | "job" | "kanban" | "goal" | "loop" | "room";

export interface MissionTurn {
  session_id: string;
  session_title: string;
  bot_id: string;
  bot_name: string;
  engine: EngineKind;
  status: SessionStatus;
  started_at?: string | null;
  last_tool?: string | null;
  tool_calls: number;
  context?: ContextUsage | null;
  origin: MissionOrigin | string;
  queued: number;
}

export interface MissionGoal {
  goal: SessionGoal;
  bot_name: string;
  session_title: string;
}

export interface MissionLoop {
  session_loop: SessionLoop;
  bot_name: string;
  session_title: string;
}

export interface MissionJobRun {
  run_id: string;
  job_id: string;
  job_name: string;
  bot_name: string;
  session_id?: string | null;
  started_at: string;
}

export interface MissionKanbanTask {
  task_id: string;
  board: string;
  title: string;
  bot_name: string;
  session_id?: string | null;
  updated_at: string;
}

export interface MissionBackgroundTask {
  session_id: string;
  session_title: string;
  bot_name: string;
  task: BackgroundTaskInfo;
}

/** An unattended run waiting for an engine rate-limit reset. */
export interface MissionParked {
  session_id: string;
  session_title: string;
  bot_id: string;
  bot_name: string;
  /** `kanban`, `goal`, `job` or `session`. */
  origin: string;
  /** Kanban card title, goal objective or job name. */
  title: string;
  task_id?: string | null;
  park: SessionPark;
}

/** A Kanban card shipped as a pull request, waiting for remote CI (`awaiting_ci`). */
export interface MissionShipping {
  task_id: string;
  board: string;
  title: string;
  bot_name: string;
  session_id?: string | null;
  pr_url?: string | null;
  /** PR number, CI state, failing / pending checks, rounds, merge state, last poll. */
  ship: KanbanShipState;
  updated_at: string;
}

/** Resume a waiting run now, or stop waiting. */
export type ParkAction = "resume_now" | "cancel";

export interface MissionSnapshot {
  turns: MissionTurn[];
  goals: MissionGoal[];
  loops: MissionLoop[];
  jobs: MissionJobRun[];
  kanban: MissionKanbanTask[];
  background: MissionBackgroundTask[];
  waiting: MissionParked[];
  shipping: MissionShipping[];
  generated_at: string;
}

/** Kind of configuration problem (`hespa_proto::ConfigIssueKind`). */
export type ConfigIssueKind = "unknown_key" | "invalid" | "newer_version" | "unreadable";

/** A problem in `config.toml`, a `.hespa.toml` or a stored bot / job / hook setting. */
export interface ConfigIssue {
  kind: ConfigIssueKind;
  /** File path, or a label such as `bot:coder` for stored settings. */
  file: string;
  line?: number | null;
  column?: number | null;
  /** Dotted key path (`telegram.allowed_user_ids`, `gates[0].stage`). */
  key: string;
  message: string;
  /** Closest known key, for unknown keys. */
  suggestion?: string | null;
}
