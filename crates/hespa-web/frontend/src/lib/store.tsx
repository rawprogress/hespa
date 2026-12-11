/* eslint-disable react-refresh/only-export-components -- the store module exports its provider together with hooks and helpers */
import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { EMPTY_ENDPOINT_MODELS, type EndpointModelsState } from "./endpoint";
import {
  copyToClipboard,
  formatModelOption,
  modelsForEngine,
  steerOutcomeToast,
  uuidv4,
} from "./format";
import type {
  ActiveRemote,
  ActiveView,
  Attachment,
  AuditEntry,
  Bot,
  BotSandboxConfig,
  BtwState,
  ChannelPairingCode,
  ChannelSendReport,
  ChannelStatus,
  IdentityGroup,
  IdentityRef,
  Checkpoint,
  ClientFrame,
  ConfirmActionState,
  CreateBotSpec,
  ReviewDraft,
  ContextRefSuggestion,
  EngineAvailability,
  EvolutionCampaign,
  EvolutionCandidate,
  EvolutionSummary,
  EvolutionVariant,
  ExportFormat,
  FrictionEpisode,
  HandoffTarget,
  ConfigIssue,
  HookConfig,
  HostNode,
  InboxMode,
  Job,
  JobRun,
  JobRunOutcome,
  EpicReport,
  KanbanBoardSettings,
  KanbanComment,
  KanbanPlan,
  KanbanTask,
  KnowledgeDoc,
  KnowledgeHit,
  LibraryItem,
  LibraryItemMeta,
  CatalogEntry,
  GalleryEntry,
  GalleryRecipe,
  MemoryFact,
  MemoryReviewReport,
  MemoryStats,
  PendingPermission,
  PermissionBehavior,
  WithdrawnPermission,
  PermissionMode,
  PlaybookCapabilities,
  PlaybookConsultData,
  PlaybookDetailData,
  PlaybookIngestProgress,
  PlaybookSearchHit,
  PlaybookSummary,
  PostfachItem,
  QuotaStats,
  RateLimitStatus,
  ReasoningEffort,
  RecalledFact,
  RemoteHostState,
  Room,
  RoomMessage,
  SandboxMode,
  SearchHit,
  ServerFrame,
  Session,
  SessionEvent,
  SessionGoal,
  SessionLoop,
  SlashCommandInfo,
  TimelineItem,
  ToastNotice,
  UpdateJobSpec,
  UserCoreProposal,
  WorktreeActionKind,
  WorktreeDiffFile,
  UpdateBotSpec,
} from "./types";
import {
  knowledgeDocSlug,
  knowledgeOpDone,
  type PendingKnowledgeOp,
  upsertKnowledgeDoc,
} from "./knowledge";
import { checkpointForMessage } from "./messageActions";
import { collectTimelineImages } from "./timelineImages";
import {
  EMPTY_TASKS_STATE,
  affectsTaskState,
  foldTaskState,
  reduceTaskState,
  type SessionTasksState,
} from "./tasks";
import {
  addPendingPermission,
  appendEventToTimeline,
  buildTimelineFromReplay,
  inspectEventEffects,
  nextIsStreaming,
  nextLiveBuffer,
  removePermission,
  withdrawPermission,
} from "./timeline";
import {
  indexBy,
  insertIfAbsent,
  moveToFront,
  omitKey,
  removeById,
  replaceById,
  setOrOmitKey,
  upsertById,
} from "./collections";
import {
  addSessionIfAbsent,
  applyBotMainSession,
  applySessionDeleted,
  applySessionUpdated,
  mainSessionOf,
  sortSessions,
} from "./sessionState";
import {
  applyKanbanTaskDeleted,
  applyKanbanTaskUpdated,
  countOpenKanbanTasks,
  dropSelectedKanbanTask,
  parseKanbanContracts,
  syncSelectedKanbanTask,
} from "./kanbanState";
import { mergeJobRuns, upsertJobRun } from "./jobRuns";

export { sortSessions } from "./sessionState";
import { type RemoteAccessState, fetchAuthStatus, useRemoteAccess } from "./remote";
import { FEATURE_HUB, type HubState, hubAddress, useHub } from "./hub";
import { type SelfUpdateState, useSelfUpdate } from "./update";
import { type MaintenanceState, useMaintenance } from "./maintenance";
import { type Route, buildPath, parseRoute, sameTarget } from "./router";
import { isEditableTarget, matchShortcut } from "./shortcuts";
import { identityKey, parseIdentities, parseIdentity } from "./identity";
import { CockpitProvider, FEATURE_NEEDS_YOU, useCockpitController } from "./cockpit";
import { channelSendSummary, normalizeChannelStatuses, parseSendCommand } from "./channels";
import { personaSyncToast } from "./persona";
import { withViewTransition } from "./motion";
import {
  FEATURE_PAGED_HISTORY,
  HISTORY_TAIL,
  LATEST_SEQ,
  type HistoryWindow,
  applyNewerPage,
  applyOlderPage,
  aroundRequest,
  mergeEvents,
  newerPageRequest,
  olderPageRequest,
  windowFromAround,
  windowFromReplay,
} from "./history";

/** Client capability: live `channel_statuses` pushes (channel status view). */
export const FEATURE_CHANNEL_STATUS = "channel_status";

/** Inbox sheet tabs. */
/** Lists the workspace views fetch on demand; see `loadedLists`. */
export type LoadedList = "memory" | "jobs" | "hooks" | "library" | "knowledge" | "audit";

export type InboxTab = "postfach" | "pairing" | "proposals";

export interface BuiltinSlashCommand {
  name: string;
  hint: string;
  desc: string;
  fromEngine?: boolean;
}

/** Prefill for the quick "Remind me" dialog. */
export interface RemindDraft {
  when: string;
  text: string;
}

interface PendingJobSubmit {
  match: (job: Job) => boolean;
  resolve: (job: Job) => void;
  reject: (err: Error) => void;
  timer: number;
}

const JOB_SUBMIT_TIMEOUT_MS = 10_000;

export const HESPA_SLASH_COMMANDS: BuiltinSlashCommand[] = [
  { name: "/clear", hint: "", desc: "Reset session context (start fresh)" },
  { name: "/goal", hint: "<objective | status | pause | resume | clear>", desc: "Manage Ralph-loop goal & quality gates" },
  { name: "/loop", hint: "<prompt | pause | resume | stop>", desc: "Run recurring prompt loop" },
  { name: "/btw", hint: "<question>", desc: "Ask side question without interrupting turn" },
  { name: "/bg", hint: "<prompt>", desc: "Launch background sub-thread" },
  { name: "/tasks", hint: "", desc: "Show running subagents & background tasks" },
  { name: "/image", hint: "", desc: "Open the latest tool result image" },
  { name: "/search", hint: "[query]", desc: "Full-text search across session transcripts" },
  { name: "/handoff", hint: "telegram | discord | slack", desc: "Push summary to messaging bridge" },
  { name: "/send", hint: "<channel>[:chat] [text]", desc: "Send text (default: last reply) to a chat channel" },
  { name: "/save", hint: "[md | json | html]", desc: "Export transcript with secret redaction" },
  { name: "/kanban", hint: "", desc: "Open multi-agent Kanban board" },
  { name: "/epic", hint: "[spec] | report | settings [board]", desc: "Plan an epic, show the epic report, or edit board ship settings" },
  { name: "/playbooks", hint: "", desc: "Open multi-media AI Playbooks" },
  { name: "/hooks", hint: "", desc: "Open event hooks & outbound webhooks" },
  { name: "/config-issues", hint: "", desc: "Config problems (unknown keys, newer version)" },
  { name: "/maintenance", hint: "", desc: "Data retention & database maintenance" },
  { name: "/memory", hint: "[review | export md|json]", desc: "Open long-term memory (remembered facts)" },
  {
    name: "/remember",
    hint: "<subject | predicate | object> or <note>",
    desc: "Save a semantic fact to Cognitive Memory",
  },
  { name: "/routines", hint: "", desc: "Open routines, schedules & run history" },
  { name: "/jobs", hint: "", desc: "Open routines & scheduled jobs" },
  { name: "/remind", hint: "[<when> | <text>]", desc: "Schedule a one-shot reminder (no LLM call)" },
  { name: "/library", hint: "", desc: "Open skills & MCP library" },
  { name: "/catalog", hint: "", desc: "Open the curated MCP & skill catalog" },
  { name: "/recipes", hint: "", desc: "Ready-made routines (briefing, CI triage, audits…)" },
  { name: "/evolve", hint: "", desc: "Open Recursive Self-Improvement (Skills & Code Archive)" },
  { name: "/knowledge", hint: "", desc: "Open shared knowledge docs" },
  { name: "/audit", hint: "", desc: "Open live audit trail" },
  { name: "/quota", hint: "", desc: "Open quota & spend analytics" },
  { name: "/inbox", hint: "", desc: "Open Inbox digests, pairing & proposals" },
  { name: "/pairing", hint: "", desc: "Review channel DM pairing requests (Telegram, Discord, Slack, Matrix, Signal, Email)" },
  { name: "/channels", hint: "", desc: "Show channel bridge status (connected, failed, queued replies)" },
  {
    name: "/identity",
    hint: "[link tg:1 slack:U2 | unlink tg:1]",
    desc: "Link one person's chat identities across channels",
  },
  { name: "/sandbox", hint: "[off | docker | podman]", desc: "Configure active bot container sandbox" },
  { name: "/worktree", hint: "[title]", desc: "Create isolated Git worktree thread" },
  { name: "/diff", hint: "", desc: "Review the active worktree thread's diff" },
  { name: "/merge", hint: "[rebase]", desc: "Merge the active worktree thread into its base branch" },
  { name: "/discard", hint: "", desc: "Discard the active worktree thread's changes and branch" },
  { name: "/rewind", hint: "[undo]", desc: "Inspect & restore turn checkpoints (undo: revert the last restore)" },
  { name: "/copy", hint: "", desc: "Copy the last assistant reply" },
  { name: "/room", hint: "[name]", desc: "Open a War-Room (or list them)" },
  { name: "/hosts", hint: "", desc: "Show remote Hespa hosts" },
  { name: "/help", hint: "", desc: "Keyboard shortcuts and slash commands" },
  { name: "/fork", hint: "[title]", desc: "Fork active session" },
  { name: "/pin", hint: "", desc: "Pin or unpin active thread in sidebar" },
  { name: "/archive", hint: "", desc: "Archive or restore active thread" },
  { name: "/rename", hint: "<title>", desc: "Rename active thread" },
  { name: "/delete", hint: "", desc: "Delete active thread (non-main)" },
  { name: "/model", hint: "[default | <model-id>]", desc: "Switch bot model" },
  { name: "/effort", hint: "[default | low | medium | high | xhigh | max]", desc: "Switch reasoning effort" },
  { name: "/mode", hint: "[bypass | acceptEdits | plan | manual]", desc: "Switch permission mode" },
  {
    name: "/steer",
    hint: "[message]",
    desc: "Switch to steer mode, or steer active turn with a message",
  },
  {
    name: "/queue",
    hint: "[message]",
    desc: "Switch to queue mode, or queue a message for next turn",
  },
  {
    name: "/theme",
    hint: "[dark | obsidian | slate | light]",
    desc: "Switch neutral architectural appearance theme",
  },
  { name: "/onboard", hint: "", desc: "Open first-run setup & onboarding wizard" },
  { name: "/update", hint: "[check | now]", desc: "Show Hespa version, check for or install updates" },
];

export type ThemeMode = "dark" | "obsidian" | "slate" | "light";

export const THEME_MODES: readonly { id: ThemeMode; label: string; isDark: boolean; metaColor: string }[] = [
  { id: "dark", label: "Neutral Dark", isDark: true, metaColor: "#09090b" },
  { id: "obsidian", label: "Obsidian (OLED)", isDark: true, metaColor: "#000000" },
  { id: "slate", label: "Linear Slate", isDark: true, metaColor: "#0b0e14" },
  { id: "light", label: "Neutral Light", isDark: false, metaColor: "#ffffff" },
] as const;

/** Puts the theme's classes and browser colour on `<html>`. */
function applyThemeClasses(theme: ThemeMode): void {
  const root = document.documentElement;
  const def = THEME_MODES.find((t) => t.id === theme) ?? THEME_MODES[0];
  root.classList.remove("theme-obsidian", "theme-slate");
  root.classList.toggle("dark", def.isDark);
  if (theme !== "dark" && theme !== "light") root.classList.add(`theme-${theme}`);
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", def.metaColor);
}

export function isDarkTheme(mode: ThemeMode): boolean {
  return THEME_MODES.find((t) => t.id === mode)?.isDark ?? true;
}

export function isKanbanSessionTitle(title: string | null | undefined): boolean {
  return (title ?? "").trimStart().toLowerCase().startsWith("kanban:");
}

export function stripKanbanPrefix(title: string | null | undefined): string {
  const trimmed = (title ?? "").trimStart();
  if (trimmed.toLowerCase().startsWith("kanban:")) {
    const rest = trimmed.slice(7).trimStart();
    if (rest.length > 0) return rest;
  }
  return trimmed;
}

export interface WorktreeModalState {
  title: string;
  output: string;
  action: WorktreeActionKind;
}

/** Confirmation of a checkpoint restore: the files it changes (`rewind_preview`). */
export interface RewindPreviewState {
  checkpointId: string;
  label: string;
  loading: boolean;
  workspace: string;
  files: WorktreeDiffFile[];

  error: string | null;
}

export interface DiffReviewState {
  sessionId: string;
  taskId: string | null;
  loading: boolean;
  prBusy: boolean;
  branch: string;
  baseBranch: string;
  files: WorktreeDiffFile[];
  prUrl: string | null;
  /** Unsent comments, summary and "seen" files, stored by the daemon per session. */
  draft: ReviewDraft;
}

export const EMPTY_REVIEW_DRAFT: ReviewDraft = { comments: [], summary: "", seen: [], updated_at: null };

export interface StreamingState {
  liveText: string;
  liveThinking: string;
}

export interface HespaStore extends SelfUpdateState {
  connected: boolean;
  hostName: string;
  daemonVersion: string;
  engines: EngineAvailability[];
  theme: ThemeMode;
  toggleTheme: () => void;
  setTheme: (mode: ThemeMode) => void;

  // Navigation
  activeView: ActiveView;
  setActiveView: (v: ActiveView) => void;
  inboxOpen: boolean;
  setInboxOpen: (v: boolean) => void;
  /** Active Inbox sheet tab. */
  inboxTab: InboxTab;
  setInboxTab: (tab: InboxTab) => void;
  /** Channels dialog (channel bridge status). */
  channelsOpen: boolean;
  setChannelsOpen: (v: boolean) => void;
  /** Live status of every channel bridge, in display order. */
  channelStatuses: ChannelStatus[];
  /** The floating navigation panel is open (navigating closes it; a pinned panel stays). */
  navPanelOpen: boolean;
  setNavPanelOpen: (v: boolean) => void;
  paletteOpen: boolean;
  setPaletteOpen: (v: boolean) => void;

  // Modals & Confirmations
  onboardingOpen: boolean;
  setOnboardingOpen: (v: boolean) => void;
  /** Routine recipe gallery dialog (`/recipes`). */
  recipesOpen: boolean;
  setRecipesOpen: (v: boolean) => void;
  /** Set by `/catalog`: the Library view opens its catalog panel and clears it. */
  libraryCatalogRequested: boolean;
  setLibraryCatalogRequested: (v: boolean) => void;
  createBotOpen: boolean;
  setCreateBotOpen: (v: boolean) => void;
  editingBot: Bot | null;
  setEditingBot: (b: Bot | null) => void;
  createThreadModal: { open: boolean; mode: "thread" | "fork"; worktree: boolean };
  openThreadModal: (mode: "thread" | "fork", worktree?: boolean) => void;
  closeThreadModal: () => void;
  createRoomOpen: boolean;
  setCreateRoomOpen: (v: boolean) => void;
  addHostOpen: boolean;
  setAddHostOpen: (v: boolean) => void;
  editingHost: HostNode | null;
  setEditingHost: (h: HostNode | null) => void;
  searchOpen: boolean;
  setSearchOpen: (v: boolean) => void;
  searchQuery: string;
  searchHits: SearchHit[];
  searchLoading: boolean;
  runHistorySearch: (query: string, botId?: string | null) => void;
  goalModalOpen: boolean;
  setGoalModalOpen: (v: boolean) => void;
  loopModalOpen: boolean;
  setLoopModalOpen: (v: boolean) => void;
  worktreeResult: WorktreeModalState | null;
  setWorktreeResult: (v: WorktreeModalState | null) => void;
  diffReview: DiffReviewState | null;
  openDiffReview: (sessionId: string, taskId?: string | null) => void;
  startDiffPr: (sessionId: string, taskId: string | null, body: string | null) => void;
  closeDiffReview: () => void;
  /** Updates the open review's draft and saves it daemon-side (`debounce` for typing). */
  updateReviewDraft: (sessionId: string, draft: ReviewDraft, debounce?: boolean) => void;
  rewindOpen: boolean;
  setRewindOpen: (v: boolean) => void;
  lightbox: { src: string; filename: string } | null;
  setLightbox: (v: { src: string; filename: string } | null) => void;
  confirmDialog: ConfirmActionState | null;
  confirmAction: (cfg: ConfirmActionState) => void;
  closeConfirmDialog: () => void;

  // Core state
  bots: Bot[];
  sessionsByBot: Record<string, Session[]>;
  activeBotId: string | null;
  activeSessionId: string | null;
  activeRoomId: string | null;
  activeRemote: ActiveRemote | null;
  selectSession: (botId: string, sessionId: string) => void;
  /** Opens a thread and scrolls to the message `seq` (search hits, `#seq-<n>` links). */
  jumpToSeq: (botId: string, sessionId: string, seq: number) => void;
  /** Pending scroll-to-message request for the timeline. */
  jumpTarget: JumpTarget | null;
  consumeJump: () => void;
  /** Paging state of the active session's history (`null`: all of it is loaded). */
  historyWindow: HistoryWindow | null;
  /** Loads the next older page, or everything down to `downToSeq` (search jumps). */
  loadOlderHistory: (downToSeq?: number) => void;
  /** Loads the next newer page of a window that does not reach the live tail. */
  loadNewerHistory: () => void;
  /** Replaces the loaded events with a window around `seq` (search jumps far back). */
  loadHistoryAround: (seq: number) => void;
  /** Replaces a window around an older message with the newest events. */
  loadLatestHistory: () => void;
  shortcutsOpen: boolean;
  setShortcutsOpen: (v: boolean) => void;
  /** Configuration problems the daemon reported (`hello_ack` / `config_issues`). */
  configIssues: ConfigIssue[];
  configIssuesOpen: boolean;
  setConfigIssuesOpen: (v: boolean) => void;
  /** Asks the daemon to re-check `config.toml` (answered with `config_issues`). */
  recheckConfig: () => void;
  selectRoom: (roomId: string) => void;
  selectRemoteBot: (
    hostName: string,
    botId: string,
    botName: string,
    sessionId?: string | null,
    sessionTitle?: string | null
  ) => void;
  deleteBot: (botId: string) => void;
  renameSession: (sessionId: string, title: string) => void;
  pinSession: (sessionId: string, pinned: boolean) => void;
  archiveSession: (sessionId: string, archived: boolean) => void;
  deleteSession: (sessionId: string) => void;

  // Timeline & streaming status (high-frequency buffers live in StreamingContext)
  timelineItems: TimelineItem[];
  isStreaming: boolean;
  pendingPermissions: PendingPermission[];
  /** Prompts the engine withdrew while they were shown (greyed out until dismissed). */
  withdrawnPermissions: WithdrawnPermission[];
  dismissWithdrawnPermission: (requestId: string) => void;
  sessionModel: string | null;
  rateLimit: RateLimitStatus | null;
  slashCommands: SlashCommandInfo[];
  inboxMode: InboxMode;
  setInboxMode: (m: InboxMode) => void;
  btwState: BtwState | null;
  setBtwState: (v: BtwState | null) => void;
  contextRefItems: ContextRefSuggestion[];
  setContextRefItems: (items: ContextRefSuggestion[]) => void;

  // Rooms & Remote Hosts
  rooms: Room[];
  roomMessages: Record<string, RoomMessage[]>;
  hosts: HostNode[];
  remoteHosts: RemoteHostState[];
  remoteSessionsByBot: Record<string, Session[]>;
  loadRemoteSessions: (hostName: string, botId: string) => void;
  removeHost: (hostId: string) => void;

  // Goals & Loops
  goalsBySession: Record<string, SessionGoal>;
  loopsBySession: Record<string, SessionLoop>;

  // Workspace views data
  kanbanBoardName: string;
  switchKanbanBoard: (board: string) => void;
  kanbanTasks: KanbanTask[];
  kanbanOpenCount: number;
  selectedKanbanTask: { task: KanbanTask; comments: KanbanComment[] } | null;
  setSelectedKanbanTask: (v: { task: KanbanTask; comments: KanbanComment[] } | null) => void;
  /** Per-board ship settings keyed by board name (from `kanban_board_settings`). */
  kanbanBoardSettings: Record<string, KanbanBoardSettings>;
  /** Epic plans keyed by board name (from `kanban_plans`). */
  kanbanPlans: Record<string, KanbanPlan>;
  /** Releases a board's planned tasks into the DAG. */
  approveKanbanPlan: (board: string) => boolean;
  /** Rejects a board's plan: feedback re-plans, none discards the planned tasks. */
  rejectKanbanPlan: (board: string, feedback?: string | null) => boolean;
  /** Last epic report received from the daemon. */
  epicReport: EpicReport | null;
  epicReportLoading: boolean;
  /** Requests an epic report for one board (`null` = all boards). */
  requestEpicReport: (board: string | null) => boolean;
  /** Pending request (palette / slash command) to open a Kanban ship dialog. */
  kanbanShipDialog: KanbanShipDialogRequest | null;
  openKanbanShipDialog: (kind: KanbanShipDialogRequest["kind"], board?: string | null) => void;
  clearKanbanShipDialog: () => void;

  /** Lists whose first daemon response has arrived (views show a loading state until then). */
  loadedLists: ReadonlySet<LoadedList>;
  memoryFacts: MemoryFact[];
  memoryStats: MemoryStats;
  memoryRecalled: RecalledFact[] | null;
  memoryHistory: { subject: string; facts: MemoryFact[] } | null;
  clearMemorySearch: () => void;
  /** Last memory review (contradicting, low-confidence, stale facts); null until requested. */
  memoryReview: MemoryReviewReport | null;
  setMemoryReview: (report: MemoryReviewReport | null) => void;

  jobs: Job[];
  jobRuns: JobRun[];
  hooks: HookConfig[];
  hookTestResults: Record<string, { ok: boolean; detail: string }>;
  libraryItems: LibraryItem[];
  botLibraryMap: Record<string, string[]>;
  /** Curated MCP / skill catalog with availability on the daemon host. */
  catalogEntries: CatalogEntry[];
  /** Onboarding recipe gallery (ready-made routines). */
  galleryEntries: GalleryEntry[];
  refreshCatalog: () => boolean;
  addCatalogRecipe: (recipeId: string) => boolean;
  applyGalleryRecipes: (botId: string, recipes: GalleryRecipe[]) => number;
  knowledgeDocs: KnowledgeDoc[];
  knowledgeHits: KnowledgeHit[] | null;
  clearKnowledgeHits: () => void;
  /** Saves a shared doc; `overwrite` replaces an existing one. Toasts once the daemon confirms. */
  saveKnowledge: (name: string, content: string, overwrite: boolean) => void;
  /** Deletes a shared doc. Toasts once the daemon confirms. */
  deleteKnowledge: (name: string) => void;
  playbooks: PlaybookSummary[];
  playbookCapabilities: PlaybookCapabilities | null;
  activePlaybook: string | null;
  selectPlaybook: (slug: string) => void;
  playbookDetail: PlaybookDetailData | null;
  playbookDoc: { playbook: string; rel_path: string; content: string } | null;
  clearPlaybookDoc: () => void;
  playbookSearchHits: PlaybookSearchHit[] | null;
  clearPlaybookSearch: () => void;
  playbookProgress: PlaybookIngestProgress | null;
  dismissPlaybookProgress: () => void;
  playbookConsult: PlaybookConsultData | null;
  playbookConsultLoading: boolean;
  runPlaybookConsult: (params: {
    playbook: string;
    question: string;
    botId: string | null;
    lang: string;
  }) => void;
  clearPlaybookConsult: () => void;
  auditEntries: AuditEntry[];
  quotaStats: QuotaStats | null;
  postfach: PostfachItem[];
  proposals: UserCoreProposal[];
  checkpoints: Checkpoint[];
  checkpointsLoading: boolean;
  /** Restore awaiting confirmation; `null` = the checkpoint list is shown. */
  rewindPreview: RewindPreviewState | null;
  /** Asks the daemon what restoring `cp` changes and shows the confirmation. */
  previewRewind: (cp: Checkpoint) => void;
  cancelRewindPreview: () => void;
  /** Restores the previewed checkpoint. */
  confirmRewind: () => void;
  /** Undoes the last restore of the active session (pre-rewind snapshot). */
  undoRewind: () => void;

  // v0.4.0 Competitive Upgrades state
  botSandboxes: Record<string, BotSandboxConfig>;
  hostAuthByHost: Record<string, string | null>;
  pairingCodes: ChannelPairingCode[];
  /** Cross-channel identity links (`/identity`). */
  identityGroups: IdentityGroup[];
  identityOpen: boolean;
  setIdentityOpen: (v: boolean) => void;
  libraryMeta: Record<string, LibraryItemMeta>;
  jobScratches: Record<string, string>;
  jobScratchLoading: Record<string, boolean>;
  kanbanContracts: Record<string, string>;

  // Scientific Recursive Self-Improvement (Evolution)
  evolutionEpisodes: FrictionEpisode[];
  evolutionCandidates: EvolutionCandidate[];
  evolutionCampaigns: EvolutionCampaign[];
  evolutionVariants: EvolutionVariant[];
  evolutionSummary: EvolutionSummary;
  evolutionOpen: boolean;
  setEvolutionOpen: (v: boolean) => void;
  refreshEvolution: () => boolean;

  // Auto-confirm settings (Memory & Evolution)
  autoConfirmMemory: boolean;
  autoConfirmEvolution: boolean;
  setAutoConfirm: (memory: boolean, evolution: boolean) => void;

  // Toast
  toast: ToastNotice | null;
  showToast: (text: string, ok?: boolean, action?: { label: string; onAction: () => void }) => void;
  dismissToast: () => void;

  // Actions
  sendFrame: (frame: ClientFrame, opts?: { silent?: boolean }) => boolean;
  /** Returns `true` when the input was sent or handled, `false` if it must stay in the composer. */
  sendChatInput: (rawText: string, attachments: Attachment[]) => boolean;
  interruptActive: () => void;
  respondPermission: (requestId: string, behavior: PermissionBehavior) => void;
  /** Answers a pending `AskUserQuestion` prompt (question text -> answer). */
  answerQuestion: (requestId: string, answers: Record<string, string>) => void;
  updateActiveBot: (
    patch: {
      model?: string | null;
      effort?: ReasoningEffort;
      permissions?: PermissionMode;
    },
    label: string
  ) => void;
  /** Model list of an OpenAI-compatible endpoint (reply to `requestEndpointModels`). */
  endpointModels: EndpointModelsState;
  /** Asks the daemon for an endpoint's models (`list_endpoint_models`). */
  requestEndpointModels: (opts: {
    baseUrl?: string | null;
    apiKey?: string | null;
    botId?: string | null;
    refresh?: boolean;
  }) => void;
  /** Creates a bot and, once it exists, stores `apiKey` for it (`set_bot_api_key`). */
  createBotWithKey: (spec: CreateBotSpec, apiKey: string | null) => boolean;
  /** Stores (or with `""` removes) a bot's API key in the daemon's `secrets.env`. */
  setBotApiKey: (botId: string, apiKey: string) => boolean;
  setBotSandbox: (
    botId: string,
    mode: SandboxMode,
    image?: string | null,
    networkNone?: boolean
  ) => boolean;
  setHostAuth: (hostId: string, authTokenEnv: string | null) => boolean;
  addHostWithAuth: (params: {
    name: string;
    wsUrl: string;
    tailscaleName: string | null;
    authTokenEnv: string | null;
  }) => boolean;
  approvePairingCode: (code: string) => boolean;
  /** Links identities of one person; returns an error message or null when sent. */
  linkIdentities: (raw: string) => string | null;
  unlinkIdentity: (identity: IdentityRef) => boolean;
  rejectPairingCode: (code: string) => boolean;
  installLibrarySkill: (sourceUrl: string, pinnedSha?: string | null) => boolean;
  curateLibraryItem: (
    itemId: string,
    patch: { pinned?: boolean | null; archived?: boolean | null }
  ) => boolean;
  getJobScratch: (jobId: string) => boolean;
  updateJobScratch: (jobId: string, scratch: string) => boolean;
  listJobRuns: (jobId?: string | null, limit?: number) => boolean;
  runJobNow: (jobId: string) => boolean;
  updateJob: (jobId: string, spec: UpdateJobSpec) => boolean;
  /**
   * Sends a `create_job` / `update_job` frame and resolves with the job from the matching
   * `job_updated` broadcast, or rejects with the daemon's error message.
   */
  submitJob: (frame: ClientFrame, match: (job: Job) => boolean) => Promise<Job>;
  /** Quick "Remind me" dialog; `null` = closed. */
  remindDraft: RemindDraft | null;
  openRemind: (draft?: Partial<RemindDraft>) => void;
  closeRemind: () => void;
  /** "Send to channel" dialog text; `null` = closed. */
  sendToChannelDraft: string | null;
  openSendToChannel: (text: string) => void;
  closeSendToChannel: () => void;
  /**
   * Sends `send_to_channel` (optionally with a file: an absolute path on the daemon host);
   * the daemon answers with `channel_sent` (shown as a toast).
   */
  sendToChannel: (target: string, text: string, file?: string | null) => boolean;
  setKanbanContract: (taskId: string, completionContract: string | null) => boolean;
  openRewindModal: () => void;
  /** "Fork from here": new thread with the conversation up to message `seq` (opened when created). */
  forkFromMessage: (seq: number) => void;
  /** "Rewind files to here": loads checkpoints, then asks before restoring the one for `seq`. */
  rewindToMessage: (seq: number) => void;
  refreshView: (view: ActiveView) => void;
  /** Devices & notifications (Web PWA sessions, pairing, push). */
  remote: RemoteAccessState;
  /** Hub: `@bot@host` requests, peers, bridge claims, peer tokens. */
  hub: HubState;
  /** Data retention and database maintenance (`/maintenance`). */
  maintenance: MaintenanceState;
}

export type JumpTarget = { sessionId: string; seq: number; nonce: number };

function readInitialRoute(): Route {
  try {
    return parseRoute(window.location.pathname, window.location.search, window.location.hash);
  } catch {
    return { kind: "home" };
  }
}

/** Bot route segment: the bot's name when it is unique, else its id. */
function botRouteSegment(bots: Bot[], botId: string): string {
  const bot = bots.find((b) => b.id === botId);
  if (!bot) return botId;
  return bots.filter((b) => b.name === bot.name).length === 1 ? bot.name : bot.id;
}

function findBotByRouteSegment(bots: Bot[], segment: string): Bot | null {
  return bots.find((b) => b.id === segment) || bots.find((b) => b.name === segment) || null;
}

/** Removes a query parameter from the address bar without reloading. */
export function stripUrlParam(...names: string[]): void {
  try {
    const url = new URL(window.location.href);
    let changed = false;
    for (const name of names) {
      if (url.searchParams.has(name)) {
        url.searchParams.delete(name);
        changed = true;
      }
    }
    if (changed) window.history.replaceState(window.history.state, "", url.toString());
  } catch {
    // ignore
  }
}

/** Dispatched on `window` when the daemon no longer accepts this browser's session. */
export const AUTH_LOST_EVENT = "hespa:auth-lost";

export interface KanbanShipDialogRequest {
  kind: "report" | "settings";
  nonce: number;
}

const HespaContext = createContext<HespaStore | null>(null);
const StreamingContext = createContext<StreamingState>({ liveText: "", liveThinking: "" });

/** Live subagent & background task state, kept apart so progress frames only re-render task UI. */
export interface TasksContextValue {
  /** Task state of the session currently shown (local or remote); empty for rooms. */
  tasks: SessionTasksState;
  tasksDialogOpen: boolean;
  setTasksDialogOpen: (open: boolean) => void;
}

const TasksContext = createContext<TasksContextValue>({
  tasks: EMPTY_TASKS_STATE,
  tasksDialogOpen: false,
  setTasksDialogOpen: () => {},
});

export function useBackgroundTasks(): TasksContextValue {
  return useContext(TasksContext);
}

export function useHespa(): HespaStore {
  const ctx = useContext(HespaContext);
  if (!ctx) throw new Error("useHespa must be used inside HespaProvider");
  return ctx;
}

export function useStreaming(): StreamingState {
  return useContext(StreamingContext);
}

function loadInitialTheme(): ThemeMode {
  try {
    const saved = window.localStorage.getItem("hespa-theme");
    if (saved && THEME_MODES.some((t) => t.id === saved)) {
      return saved as ThemeMode;
    }
    return "dark";
  } catch {
    return "dark";
  }
}

export function HespaProvider({ children }: { children: React.ReactNode }) {
  const [connected, setConnected] = useState(false);
  const [hostName, setHostName] = useState("");
  const [daemonVersion, setDaemonVersion] = useState("0.4.0");
  const [engines, setEngines] = useState<EngineAvailability[]>([]);
  const [theme, setThemeState] = useState<ThemeMode>(loadInitialTheme);

  const initialRouteRef = useRef<Route | null>(null);
  if (initialRouteRef.current === null) initialRouteRef.current = readInitialRoute();
  const initialRoute = initialRouteRef.current;
  const [activeView, setActiveViewState] = useState<ActiveView>(
    initialRoute.kind === "view" ? initialRoute.view : "chat"
  );
  const [inboxOpen, setInboxOpen] = useState(
    initialRoute.kind === "overlay" && initialRoute.overlay === "inbox"
  );
  const [inboxTab, setInboxTab] = useState<InboxTab>("postfach");
  const [channelsOpen, setChannelsOpen] = useState(
    initialRoute.kind === "overlay" && initialRoute.overlay === "channels"
  );
  const [channelStatuses, setChannelStatuses] = useState<ChannelStatus[]>(() =>
    normalizeChannelStatuses([])
  );
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [configIssues, setConfigIssues] = useState<ConfigIssue[]>([]);
  const [configIssuesOpen, setConfigIssuesOpen] = useState(false);
  const [jumpTarget, setJumpTarget] = useState<JumpTarget | null>(
    initialRoute.kind === "session" && initialRoute.seq
      ? { sessionId: initialRoute.session, seq: initialRoute.seq, nonce: 0 }
      : null
  );
  /** `#seq-<n>` shown in the URL for the active thread. */
  const [urlSeq, setUrlSeq] = useState<{ sessionId: string; seq: number } | null>(
    initialRoute.kind === "session" && initialRoute.seq
      ? { sessionId: initialRoute.session, seq: initialRoute.seq }
      : null
  );
  const [navPanelOpen, setNavPanelOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);

  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const [recipesOpen, setRecipesOpen] = useState(false);
  const [libraryCatalogRequested, setLibraryCatalogRequested] = useState(false);
  const onboardingCheckedRef = useRef(false);
  const [createBotOpen, setCreateBotOpen] = useState(false);
  const [editingBot, setEditingBot] = useState<Bot | null>(null);
  const [endpointModels, setEndpointModels] = useState<EndpointModelsState>(EMPTY_ENDPOINT_MODELS);
  const endpointModelsUrlRef = useRef("");
  /** Key to store once the bot named here is created (`createBotWithKey`). */
  const pendingBotKeyRef = useRef<{ name: string; key: string } | null>(null);
  const [createThreadModal, setCreateThreadModal] = useState<{
    open: boolean;
    mode: "thread" | "fork";
    worktree: boolean;
  }>({ open: false, mode: "thread", worktree: false });
  const [createRoomOpen, setCreateRoomOpen] = useState(false);
  const [addHostOpen, setAddHostOpen] = useState(false);
  const [editingHost, setEditingHost] = useState<HostNode | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  const [searchLoading, setSearchLoading] = useState(false);
  const [goalModalOpen, setGoalModalOpen] = useState(false);
  const [loopModalOpen, setLoopModalOpen] = useState(false);
  const [remindDraft, setRemindDraft] = useState<RemindDraft | null>(null);
  const [sendToChannelDraft, setSendToChannelDraft] = useState<string | null>(null);
  const pendingJobSubmitsRef = useRef<PendingJobSubmit[]>([]);
  const pendingKnowledgeRef = useRef<PendingKnowledgeOp | null>(null);
  const [worktreeResult, setWorktreeResult] = useState<WorktreeModalState | null>(null);
  const [diffReview, setDiffReview] = useState<DiffReviewState | null>(null);
  const [rewindOpen, setRewindOpen] = useState(false);
  const [lightbox, setLightbox] = useState<{ src: string; filename: string } | null>(null);
  const [confirmDialog, setConfirmDialog] = useState<ConfirmActionState | null>(null);

  const [bots, setBots] = useState<Bot[]>([]);
  const [sessionsByBot, setSessionsByBot] = useState<Record<string, Session[]>>({});
  const [activeBotId, setActiveBotId] = useState<string | null>(null);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [activeRoomId, setActiveRoomId] = useState<string | null>(null);
  const [activeRemote, setActiveRemote] = useState<ActiveRemote | null>(null);

  const [timelineItems, setTimelineItems] = useState<TimelineItem[]>([]);
  const timelineItemsRef = useRef<TimelineItem[]>([]);
  timelineItemsRef.current = timelineItems;
  const [liveText, setLiveText] = useState("");
  const [liveThinking, setLiveThinking] = useState("");
  const [isStreaming, setIsStreaming] = useState(false);
  const [pendingPermissions, setPendingPermissions] = useState<PendingPermission[]>([]);
  const pendingPermissionsRef = useRef<PendingPermission[]>([]);
  useEffect(() => {
    pendingPermissionsRef.current = pendingPermissions;
  }, [pendingPermissions]);
  const [withdrawnPermissions, setWithdrawnPermissions] = useState<WithdrawnPermission[]>([]);
  const dismissWithdrawnPermission = useCallback((requestId: string) => {
    setWithdrawnPermissions((ws) => removePermission(ws, requestId));
  }, []);
  const [sessionModel, setSessionModel] = useState<string | null>(null);
  const [rateLimit, setRateLimit] = useState<RateLimitStatus | null>(null);
  const [tasksBySession, setTasksBySession] = useState<Record<string, SessionTasksState>>({});
  const [tasksDialogOpen, setTasksDialogOpen] = useState(false);
  const [slashCommands, setSlashCommands] = useState<SlashCommandInfo[]>([]);
  const [inboxMode, setInboxMode] = useState<InboxMode>("queue");
  const [btwState, setBtwState] = useState<BtwState | null>(null);
  const [contextRefItems, setContextRefItems] = useState<ContextRefSuggestion[]>([]);

  const [rooms, setRooms] = useState<Room[]>([]);
  const [roomMessages, setRoomMessages] = useState<Record<string, RoomMessage[]>>({});
  const [hosts, setHosts] = useState<HostNode[]>([]);
  const [remoteHosts, setRemoteHosts] = useState<RemoteHostState[]>([]);
  const [remoteSessionsByBot, setRemoteSessionsByBot] = useState<Record<string, Session[]>>({});

  const [goalsBySession, setGoalsBySession] = useState<Record<string, SessionGoal>>({});
  const [loopsBySession, setLoopsBySession] = useState<Record<string, SessionLoop>>({});

  const [kanbanBoardName, setKanbanBoardName] = useState("");
  const [kanbanTasks, setKanbanTasks] = useState<KanbanTask[]>([]);
  const [kanbanOpenCount, setKanbanOpenCount] = useState(0);
  const [selectedKanbanTask, setSelectedKanbanTask] = useState<{
    task: KanbanTask;
    comments: KanbanComment[];
  } | null>(null);
  const [kanbanBoardSettings, setKanbanBoardSettings] = useState<
    Record<string, KanbanBoardSettings>
  >({});
  const [kanbanPlans, setKanbanPlans] = useState<Record<string, KanbanPlan>>({});
  const [epicReport, setEpicReport] = useState<EpicReport | null>(null);
  const [epicReportLoading, setEpicReportLoading] = useState(false);
  const [kanbanShipDialog, setKanbanShipDialog] = useState<KanbanShipDialogRequest | null>(
    null
  );

  const [loadedLists, setLoadedLists] = useState<ReadonlySet<LoadedList>>(() => new Set());
  const markLoaded = useCallback((list: LoadedList) => {
    setLoadedLists((prev) => (prev.has(list) ? prev : new Set(prev).add(list)));
  }, []);
  const [memoryFacts, setMemoryFacts] = useState<MemoryFact[]>([]);
  const [memoryStats, setMemoryStats] = useState<MemoryStats>({
    active_facts: 0,
    invalidated_facts: 0,
    confirmed_facts: 0,
    inferred_facts: 0,
    total_recalls: 0,
    access_log_rows: 0,
  });
  const [memoryRecalled, setMemoryRecalled] = useState<RecalledFact[] | null>(null);
  const [memoryHistory, setMemoryHistory] = useState<{
    subject: string;
    facts: MemoryFact[];
  } | null>(null);
  const [memoryReview, setMemoryReview] = useState<MemoryReviewReport | null>(null);

  const [jobs, setJobs] = useState<Job[]>([]);
  const [jobRuns, setJobRuns] = useState<JobRun[]>([]);
  const [hooks, setHooks] = useState<HookConfig[]>([]);
  const [hookTestResults, setHookTestResults] = useState<
    Record<string, { ok: boolean; detail: string }>
  >({});
  const [libraryItems, setLibraryItems] = useState<LibraryItem[]>([]);
  const [botLibraryMap, setBotLibraryMap] = useState<Record<string, string[]>>({});
  const [catalogEntries, setCatalogEntries] = useState<CatalogEntry[]>([]);
  const [galleryEntries, setGalleryEntries] = useState<GalleryEntry[]>([]);
  const [knowledgeDocs, setKnowledgeDocs] = useState<KnowledgeDoc[]>([]);
  const [knowledgeHits, setKnowledgeHits] = useState<KnowledgeHit[] | null>(null);
  const [playbooks, setPlaybooks] = useState<PlaybookSummary[]>([]);
  const [playbookCapabilities, setPlaybookCapabilities] = useState<PlaybookCapabilities | null>(
    null
  );
  const [activePlaybook, setActivePlaybook] = useState<string | null>(null);
  const [playbookDetail, setPlaybookDetail] = useState<PlaybookDetailData | null>(null);
  const [playbookDoc, setPlaybookDoc] = useState<{
    playbook: string;
    rel_path: string;
    content: string;
  } | null>(null);
  const [playbookSearchHits, setPlaybookSearchHits] = useState<PlaybookSearchHit[] | null>(null);
  const [playbookProgress, setPlaybookProgress] = useState<PlaybookIngestProgress | null>(null);
  const [playbookConsult, setPlaybookConsult] = useState<PlaybookConsultData | null>(null);
  const [playbookConsultLoading, setPlaybookConsultLoading] = useState(false);
  const [auditEntries, setAuditEntries] = useState<AuditEntry[]>([]);
  const [quotaStats, setQuotaStats] = useState<QuotaStats | null>(null);
  const [postfach, setPostfach] = useState<PostfachItem[]>([]);
  const [proposals, setProposals] = useState<UserCoreProposal[]>([]);
  const [checkpoints, setCheckpoints] = useState<Checkpoint[]>([]);
  const [checkpointsLoading, setCheckpointsLoading] = useState(false);
  const [rewindPreview, setRewindPreview] = useState<RewindPreviewState | null>(null);
  const rewindPreviewRef = useRef<RewindPreviewState | null>(null);
  rewindPreviewRef.current = rewindPreview;
  /** Session and pre-rewind snapshot ref of the last restore run from this tab. */
  const lastRewindUndoRef = useRef<{ sessionId: string; ref: string } | null>(null);

  // v0.4.0 state
  const [botSandboxes, setBotSandboxes] = useState<Record<string, BotSandboxConfig>>({});
  const [hostAuthByHost, setHostAuthByHost] = useState<Record<string, string | null>>({});
  const [pairingCodes, setPairingCodes] = useState<ChannelPairingCode[]>([]);
  const [identityGroups, setIdentityGroups] = useState<IdentityGroup[]>([]);
  const [identityOpen, setIdentityOpenState] = useState(false);
  const [libraryMeta, setLibraryMeta] = useState<Record<string, LibraryItemMeta>>({});
  const [jobScratches, setJobScratches] = useState<Record<string, string>>({});
  const [jobScratchLoading, setJobScratchLoading] = useState<Record<string, boolean>>({});
  const [kanbanContracts, setKanbanContracts] = useState<Record<string, string>>({});
  const pendingHostAuthRef = useRef<Record<string, string>>({});

  // Evolution (RSI) state
  const [evolutionEpisodes, setEvolutionEpisodes] = useState<FrictionEpisode[]>([]);
  const [evolutionCandidates, setEvolutionCandidates] = useState<EvolutionCandidate[]>([]);
  const [evolutionCampaigns, setEvolutionCampaigns] = useState<EvolutionCampaign[]>([]);
  const [evolutionVariants, setEvolutionVariants] = useState<EvolutionVariant[]>([]);
  const [evolutionSummary, setEvolutionSummary] = useState<EvolutionSummary>({
    open_episodes: 0,
    pending_candidates: 0,
    active_skills: 0,
    retired_skills: 0,
    campaigns_count: 0,
    passed_variants: 0,
    frontier_variants: 0,
  });
  const [evolutionOpen, setEvolutionOpenState] = useState(false);

  // Auto-confirm settings (Memory & Evolution, default true)
  const [autoConfirmMemory, setAutoConfirmMemory] = useState(true);
  const [autoConfirmEvolution, setAutoConfirmEvolution] = useState(true);

  const [toast, setToast] = useState<ToastNotice | null>(null);
  const toastTimerRef = useRef<number | null>(null);

  const wsRef = useRef<WebSocket | null>(null);
  const activeSessionRef = useRef<string | null>(null);
  const activeBotRef = useRef<string | null>(null);
  const activeRoomRef = useRef<string | null>(null);
  const activeRemoteRef = useRef<ActiveRemote | null>(null);
  const activeViewRef = useRef<ActiveView>(
    initialRoute.kind === "view" ? initialRoute.view : "chat"
  );
  const activePlaybookRef = useRef<string | null>(null);
  const kanbanBoardRef = useRef<string>("");
  const kanbanTasksRef = useRef<KanbanTask[]>([]);
  const sessionsByBotRef = useRef<Record<string, Session[]>>({});
  /** Thread / bot / room route from the URL that waits for its data (deep links). */
  const pendingRouteRef = useRef<Route | null>(
    initialRoute.kind === "session" || initialRoute.kind === "bot" || initialRoute.kind === "room"
      ? initialRoute
      : null
  );
  /** Bots whose session list arrived since the last `bots` frame. */
  const sessionsLoadedRef = useRef<Set<string>>(new Set());
  /** Next URL update replaces the history entry (automatic selection, back/forward). */
  const replaceNextNavRef = useRef(true);
  /** `performance.now()` of the last `popstate`; URL writes right after it replace. */
  const lastPopAtRef = useRef(0);
  /** Path below an overlay (`/inbox`, `/settings`) that we pushed; closing it goes back. */
  const overlayBaseRef = useRef<string | null>(null);
  const botsRef = useRef<Bot[]>([]);
  /** Steer-mode deliveries sent during a running turn, waiting for the daemon's
   * `user_message` event to say whether they were steered or queued. */
  const pendingSteersRef = useRef<Set<string>>(new Set());
  const enginesRef = useRef<EngineAvailability[]>([]);
  const themeRef = useRef<ThemeMode>(theme);
  const lastEventSeqRef = useRef<number>(0);
  /** Durable events of the active session loaded so far (rebuilt into the timeline when
   * an older page is prepended). */
  const loadedEventsRef = useRef<SessionEvent[]>([]);
  const [historyWindow, setHistoryWindow] = useState<HistoryWindow | null>(null);
  const historyWindowRef = useRef<HistoryWindow | null>(null);
  historyWindowRef.current = historyWindow;
  /** Live events held back while a window around an older message is shown. */
  const heldLiveEventsRef = useRef<SessionEvent[]>([]);
  const lastRemoteEventSeqRef = useRef<number>(0);
  const incrementalReplaySessionRef = useRef<string | null>(null);
  const incrementalRemoteSessionRef = useRef<string | null>(null);
  const evolutionCandidatesRef = useRef<EvolutionCandidate[]>([]);
  const evolutionVariantsRef = useRef<EvolutionVariant[]>([]);
  const evolutionOpenRef = useRef<boolean>(false);
  const jobsRef = useRef<Job[]>([]);
  const autoConfirmMemoryRef = useRef<boolean>(true);
  const autoConfirmEvolutionRef = useRef<boolean>(true);

  activeSessionRef.current = activeSessionId;
  activeBotRef.current = activeBotId;
  activeRoomRef.current = activeRoomId;
  activeRemoteRef.current = activeRemote;
  activeViewRef.current = activeView;
  activePlaybookRef.current = activePlaybook;
  kanbanBoardRef.current = kanbanBoardName;
  kanbanTasksRef.current = kanbanTasks;
  sessionsByBotRef.current = sessionsByBot;
  botsRef.current = bots;
  enginesRef.current = engines;
  themeRef.current = theme;
  evolutionCandidatesRef.current = evolutionCandidates;
  evolutionVariantsRef.current = evolutionVariants;
  evolutionOpenRef.current = evolutionOpen;
  jobsRef.current = jobs;
  autoConfirmMemoryRef.current = autoConfirmMemory;
  autoConfirmEvolutionRef.current = autoConfirmEvolution;

  // Apply theme to <html>
  useEffect(() => {
    applyThemeClasses(theme);
    try {
      window.localStorage.setItem("hespa-theme", theme);
    } catch {
      // ignore storage errors
    }
  }, [theme]);

  const setTheme = useCallback((mode: ThemeMode) => {
    // Cross-fade the whole page into the new theme (View Transitions where supported).
    withViewTransition(() => {
      applyThemeClasses(mode);
      setThemeState(mode);
    });
  }, []);

  const showToast = useCallback(
    (text: string, ok = false, action?: { label: string; onAction: () => void }) => {
      if (toastTimerRef.current) window.clearTimeout(toastTimerRef.current);
      setToast({
        id: uuidv4(),
        text,
        ok,
        actionLabel: action?.label,
        onAction: action?.onAction,
      });
      toastTimerRef.current = window.setTimeout(() => {
        setToast(null);
      }, action ? 7000 : 4200);
    },
    []
  );

  /** After a message is sent during a running turn: queued messages say so right away;
   * steer-mode messages wait for the daemon's `user_message` event (steered or queued). */
  const noteRunningSend = useCallback(
    (botId: string | null, sid: string, deliveryId: string, mode: InboxMode) => {
      const sess = botId
        ? (sessionsByBotRef.current[botId] || []).find((x) => x.id === sid)
        : undefined;
      if (sess?.status !== "running") return;
      if (mode === "steer") pendingSteersRef.current.add(deliveryId);
      else showToast(steerOutcomeToast(false), true);
    },
    [showToast]
  );

  const dismissToast = useCallback(() => {
    if (toastTimerRef.current) window.clearTimeout(toastTimerRef.current);
    setToast(null);
  }, []);

  const toggleTheme = useCallback(() => {
    const idx = THEME_MODES.findIndex((t) => t.id === themeRef.current);
    const next = THEME_MODES[(idx + 1) % THEME_MODES.length];
    withViewTransition(() => {
      applyThemeClasses(next.id);
      setThemeState(next.id);
    });
    showToast(`Theme → ${next.label}`, true);
  }, [showToast]);

  const sendFrame = useCallback(
    (frame: ClientFrame, opts?: { silent?: boolean }): boolean => {
      const ws = wsRef.current;
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify(frame));
        return true;
      }
      if (!opts?.silent) {
        showToast("Disconnected from daemon — action not sent", false);
      }
      return false;
    },
    [showToast]
  );

  const selfUpdate = useSelfUpdate(sendFrame);
  const { handleUpdateFrame, noteDaemonVersion } = selfUpdate;
  const remote = useRemoteAccess(sendFrame, showToast);
  const { handleRemoteFrame } = remote;
  const hostNames = useMemo(() => hosts.map((h) => h.name), [hosts]);
  const hub = useHub(sendFrame, showToast, hostNames);
  const { handleHubFrame } = hub;
  const maintenance = useMaintenance(sendFrame, showToast);
  const { handleMaintenanceFrame } = maintenance;
  const hubRef = useRef<HubState>(hub);
  hubRef.current = hub;

  const cockpit = useCockpitController(sendFrame, showToast, activeView, connected);
  const {
    handleFrame: handleCockpitFrame,
    onHello: onCockpitHello,
    onError: onCockpitError,
  } = cockpit;

  const confirmAction = useCallback((cfg: ConfirmActionState) => {
    setConfirmDialog(cfg);
  }, []);

  const closeConfirmDialog = useCallback(() => {
    setConfirmDialog(null);
  }, []);

  const selectSession = useCallback(
    (botId: string, sessionId: string, opts?: { keepView?: boolean; auto?: boolean }) => {
      if (opts?.auto) replaceNextNavRef.current = true;
      const prevId = activeSessionRef.current;
      if (prevId && prevId !== sessionId) {
        sendFrame({ type: "unsubscribe", session_id: prevId }, { silent: true });
      }
      lastEventSeqRef.current = 0;
      incrementalReplaySessionRef.current = null;
      setActiveRoomId(null);
      setActiveRemote(null);
      setActiveBotId(botId);
      setActiveSessionId(sessionId);
      if (!opts?.keepView) setActiveViewState("chat");
      setNavPanelOpen(false);
      setUrlSeq((cur) => (cur && cur.sessionId === sessionId ? cur : null));
      setTimelineItems([]);
      setLiveText("");
      setLiveThinking("");
      setIsStreaming(false);
      setPendingPermissions([]);
      setWithdrawnPermissions([]);
      setSessionModel(null);
      setBtwState(null);
      setTasksBySession((prev) => omitKey(prev, sessionId));
      loadedEventsRef.current = [];
      heldLiveEventsRef.current = [];
      setHistoryWindow(null);
      sendFrame({ type: "subscribe", session_id: sessionId, after_seq: 0, tail: HISTORY_TAIL });
      sendFrame({ type: "mark_read", session_id: sessionId }, { silent: true });
    },
    [sendFrame]
  );

  const selectRoom = useCallback(
    (roomId: string) => {
      if (activeSessionRef.current) {
        sendFrame({ type: "unsubscribe", session_id: activeSessionRef.current }, { silent: true });
      }
      lastEventSeqRef.current = 0;
      loadedEventsRef.current = [];
      heldLiveEventsRef.current = [];
      setHistoryWindow(null);
      setActiveSessionId(null);
      setActiveRemote(null);
      setActiveRoomId(roomId);
      setActiveViewState("chat");
      setNavPanelOpen(false);
      setBtwState(null);
      setLiveText("");
      setLiveThinking("");
      setIsStreaming(false);
      sendFrame({ type: "list_room_messages", room_id: roomId });
    },
    [sendFrame]
  );

  const loadRemoteSessions = useCallback(
    (hostNameArg: string, botId: string) => {
      sendFrame({
        type: "remote_list_sessions",
        host_name: hostNameArg,
        bot_id: botId,
      });
    },
    [sendFrame]
  );

  const selectRemoteBot = useCallback(
    (
      hostNameArg: string,
      botId: string,
      botName: string,
      sessionId?: string | null,
      sessionTitle?: string | null
    ) => {
      if (activeSessionRef.current) {
        sendFrame({ type: "unsubscribe", session_id: activeSessionRef.current }, { silent: true });
      }
      lastRemoteEventSeqRef.current = 0;
      incrementalRemoteSessionRef.current = null;
      loadedEventsRef.current = [];
      heldLiveEventsRef.current = [];
      setHistoryWindow(null);
      setActiveSessionId(null);
      setActiveRoomId(null);
      setActiveViewState("chat");
      setNavPanelOpen(false);
      setTimelineItems([]);
      setLiveText("");
      setLiveThinking("");
      setIsStreaming(false);
      setPendingPermissions([]);
      setWithdrawnPermissions([]);
      setBtwState(null);
      if (sessionId) setTasksBySession((prev) => omitKey(prev, sessionId));
      setActiveRemote({
        hostName: hostNameArg,
        botId,
        botName,
        sessionId: sessionId ?? null,
        sessionTitle: sessionTitle ?? null,
        status: "idle",
      });
      if (sessionId) {
        sendFrame({
          type: "remote_subscribe",
          host_name: hostNameArg,
          session_id: sessionId,
          after_seq: 0,
          tail: HISTORY_TAIL,
        });
      }
      sendFrame(
        {
          type: "remote_list_sessions",
          host_name: hostNameArg,
          bot_id: botId,
        },
        { silent: Boolean(sessionId) }
      );
    },
    [sendFrame]
  );

  const removeHost = useCallback(
    (hostId: string) => {
      const ok = sendFrame({ type: "remove_host", host_id: hostId });
      if (ok) {
        sendFrame({ type: "list_remote_bots" }, { silent: true });
        showToast("Remote host removed", true);
      }
    },
    [sendFrame, showToast]
  );

  const deleteBot = useCallback(
    (botId: string) => {
      const ok = sendFrame({ type: "delete_bot", bot_id: botId });
      if (ok) {
        showToast("Bot deleted", true);
      }
    },
    [sendFrame, showToast]
  );

  const renameSession = useCallback(
    (sessionId: string, title: string) => {
      const trimmed = title.trim();
      if (!trimmed) return;
      const ok = sendFrame({ type: "rename_session", session_id: sessionId, title: trimmed });
      if (ok) {
        showToast(`Renamed to "${trimmed}"`, true);
      }
    },
    [sendFrame, showToast]
  );

  const pinSession = useCallback(
    (sessionId: string, pinned: boolean) => {
      const ok = sendFrame({ type: "pin_session", session_id: sessionId, pinned });
      if (ok) {
        showToast(pinned ? "Pinned thread" : "Unpinned thread", true);
      }
    },
    [sendFrame, showToast]
  );

  const archiveSession = useCallback(
    (sessionId: string, archived: boolean) => {
      const ok = sendFrame({ type: "archive_session", session_id: sessionId, archived });
      if (ok) {
        showToast(archived ? "Archived thread" : "Restored thread", true);
      }
    },
    [sendFrame, showToast]
  );

  const deleteSession = useCallback(
    (sessionId: string) => {
      const ok = sendFrame({ type: "delete_session", session_id: sessionId });
      if (ok) {
        showToast("Thread deleted", true);
      }
    },
    [sendFrame, showToast]
  );

  const runHistorySearch = useCallback(
    (query: string, botId: string | null = null) => {
      const trimmed = query.trim();
      setSearchQuery(trimmed);
      if (!trimmed) {
        setSearchHits([]);
        setSearchLoading(false);
        return;
      }
      setSearchLoading(true);
      const sent = sendFrame({
        type: "search_history",
        query: trimmed,
        bot_id: botId || null,
        limit: 40,
      });
      if (!sent) setSearchLoading(false);
    },
    [sendFrame]
  );

  const selectPlaybook = useCallback(
    (slug: string) => {
      setActivePlaybook(slug);
      setPlaybookDoc(null);
      setPlaybookSearchHits(null);
      setPlaybookConsult(null);
      setPlaybookConsultLoading(false);
      sendFrame({ type: "get_playbook", name: slug });
    },
    [sendFrame]
  );

  const runPlaybookConsult = useCallback(
    ({
      playbook,
      question,
      botId,
      lang,
    }: {
      playbook: string;
      question: string;
      botId: string | null;
      lang: string;
    }) => {
      setPlaybookConsultLoading(true);
      setPlaybookConsult(null);
      const sent = sendFrame({
        type: "consult_playbook",
        playbook,
        question,
        bot_id: botId,
        lang,
        limit: 6,
      });
      if (!sent) setPlaybookConsultLoading(false);
    },
    [sendFrame]
  );

  const switchKanbanBoard = useCallback(
    (board: string) => {
      const clean = board.trim();
      kanbanBoardRef.current = clean;
      setKanbanBoardName(clean);
      setSelectedKanbanTask(null);
      sendFrame({ type: "list_kanban", board: clean || null });
    },
    [sendFrame]
  );

  const requestEpicReport = useCallback(
    (board: string | null): boolean => {
      const clean = board?.trim() || null;
      setEpicReportLoading(true);
      const sent = sendFrame({ type: "get_epic_report", board: clean });
      if (!sent) setEpicReportLoading(false);
      return sent;
    },
    [sendFrame]
  );

  const approveKanbanPlan = useCallback(
    (board: string): boolean => sendFrame({ type: "approve_kanban_plan", board }),
    [sendFrame]
  );

  const rejectKanbanPlan = useCallback(
    (board: string, feedback?: string | null): boolean =>
      sendFrame({ type: "reject_kanban_plan", board, feedback: feedback?.trim() || null }),
    [sendFrame]
  );

  const openKanbanShipDialog = useCallback(
    (kind: KanbanShipDialogRequest["kind"], board?: string | null) => {
      const clean = board?.trim();
      if (clean) switchKanbanBoard(clean);
      setKanbanShipDialog({ kind, nonce: Date.now() });
    },
    [switchKanbanBoard]
  );

  const clearKanbanShipDialog = useCallback(() => setKanbanShipDialog(null), []);

  const refreshView = useCallback(
    (view: ActiveView) => {
      switch (view) {
        case "kanban":
          sendFrame({ type: "list_kanban", board: null });
          sendFrame({ type: "list_kanban_contracts" }, { silent: true });
          sendFrame({ type: "list_kanban_plans" }, { silent: true });
          break;
        case "playbooks":
          sendFrame({ type: "list_playbooks" });
          break;
        case "memory":
          sendFrame({ type: "list_memory", bot_id: null, include_invalidated: false, limit: 80 });
          sendFrame({ type: "get_auto_confirm" }, { silent: true });
          break;
        case "jobs":
          sendFrame({ type: "list_jobs", bot_id: null });
          sendFrame({ type: "list_job_runs", job_id: null, limit: 50 }, { silent: true });
          sendFrame({ type: "list_evolution" }, { silent: true });
          sendFrame({ type: "list_playbooks" }, { silent: true });
          break;
        case "hooks":
          sendFrame({ type: "list_hooks" });
          break;
        case "library":
          sendFrame({ type: "list_library" });
          sendFrame({ type: "list_library_meta" }, { silent: true });
          sendFrame({ type: "list_catalog" }, { silent: true });
          if (activeBotRef.current) {
            sendFrame({ type: "list_bot_library", bot_id: activeBotRef.current });
          }
          break;
        case "knowledge":
          sendFrame({ type: "list_knowledge" });
          break;
        case "audit":
          sendFrame({ type: "list_audit", bot_id: null, kind: null, limit: 150 });
          break;
        case "quota":
          sendFrame({ type: "get_quota_stats" });
          break;
        default:
          break;
      }
    },
    [sendFrame]
  );

  const setActiveView = useCallback(
    (v: ActiveView) => {
      setActiveViewState(v);
      setNavPanelOpen(false);
      if (v !== "chat") refreshView(v);
    },
    [refreshView]
  );

  // ---------------------------------------------------------------------------------
  // URL routing (see lib/router.ts)
  // ---------------------------------------------------------------------------------

  const remoteRef = useRef<RemoteAccessState | null>(null);
  remoteRef.current = remote;

  /** Resolves a deep link waiting for `list` (sessions of bot `bid`); true if it selected. */
  const resolvePendingRoute = useCallback(
    (bid: string, list: Session[]): boolean => {
      const pending = pendingRouteRef.current;
      if (!pending) return false;
      if (pending.kind === "session" && list.some((s) => s.id === pending.session)) {
        pendingRouteRef.current = null;
        selectSession(bid, pending.session, { auto: true });
        if (pending.seq) {
          setUrlSeq({ sessionId: pending.session, seq: pending.seq });
          setJumpTarget({ sessionId: pending.session, seq: pending.seq, nonce: Date.now() });
        }
        return true;
      }
      if (pending.kind === "bot") {
        const bot = findBotByRouteSegment(botsRef.current, pending.bot);
        if (bot && bot.id === bid) {
          pendingRouteRef.current = null;
          const main = mainSessionOf(list);
          if (main) {
            selectSession(bid, main.id, { auto: true });
            return true;
          }
          return false;
        }
      }
      const bots = botsRef.current;
      if (
        pending.kind !== "room" &&
        bots.length > 0 &&
        bots.every((b) => sessionsLoadedRef.current.has(b.id))
      ) {
        pendingRouteRef.current = null;
        replaceNextNavRef.current = true;
        showToast("The linked thread or bot was not found", false);
      }
      return false;
    },
    [selectSession, showToast]
  );

  const routeApiRef = useRef({ resolvePendingRoute, selectRoom });
  routeApiRef.current = { resolvePendingRoute, selectRoom };

  /** Applies a route from the address bar (back/forward, notification clicks). */
  const applyRoute = useCallback(
    (route: Route) => {
      const remoteApi = remoteRef.current;
      if (route.kind === "overlay") {
        if (route.overlay === "inbox") setInboxOpen(true);
        else if (route.overlay === "channels") setChannelsOpen(true);
        else remoteApi?.setDevicesOpen(true);
        return;
      }
      overlayBaseRef.current = null;
      setInboxOpen(false);
      setChannelsOpen(false);
      if (remoteApi?.devicesOpen) remoteApi.setDevicesOpen(false);
      switch (route.kind) {
        case "home":
          setActiveViewState("chat");
          return;
        case "view":
          setActiveView(route.view);
          return;
        case "room":
          if (activeRoomRef.current !== route.room) selectRoom(route.room);
          else setActiveViewState("chat");
          return;
        case "bot": {
          const bot = findBotByRouteSegment(botsRef.current, route.bot);
          const list = bot ? sessionsByBotRef.current[bot.id] : undefined;
          const main = list ? mainSessionOf(list) : null;
          if (!bot || !main) {
            pendingRouteRef.current = route;
            return;
          }
          if (activeSessionRef.current !== main.id || activeRoomRef.current || activeRemoteRef.current) {
            selectSession(bot.id, main.id);
          } else {
            setActiveViewState("chat");
          }
          setUrlSeq(null);
          return;
        }
        case "session": {
          const owner = Object.entries(sessionsByBotRef.current).find(([, list]) =>
            list.some((x) => x.id === route.session)
          );
          if (!owner) {
            pendingRouteRef.current = route;
            return;
          }
          if (
            activeSessionRef.current !== route.session ||
            activeRoomRef.current ||
            activeRemoteRef.current
          ) {
            selectSession(owner[0], route.session);
          } else {
            setActiveViewState("chat");
          }
          if (route.seq) {
            setUrlSeq({ sessionId: route.session, seq: route.seq });
            setJumpTarget({ sessionId: route.session, seq: route.seq, nonce: Date.now() });
          } else {
            setUrlSeq(null);
          }
          return;
        }
      }
    },
    [selectRoom, selectSession, setActiveView]
  );

  useEffect(() => {
    const onPop = () => {
      lastPopAtRef.current = performance.now();
      applyRoute(readInitialRoute());
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, [applyRoute]);

  const jumpToSeq = useCallback(
    (botId: string, sessionId: string, seq: number) => {
      if (
        activeSessionRef.current !== sessionId ||
        activeRoomRef.current ||
        activeRemoteRef.current
      ) {
        selectSession(botId, sessionId);
      } else {
        setActiveViewState("chat");
      }
      setUrlSeq({ sessionId, seq });
      setJumpTarget({ sessionId, seq, nonce: Date.now() });
    },
    [selectSession]
  );
  const consumeJump = useCallback(() => setJumpTarget(null), []);

  const loadOlderHistory = useCallback(
    (downToSeq?: number) => {
      const frame = olderPageRequest(historyWindowRef.current, downToSeq);
      if (!frame) return;
      setHistoryWindow((cur) => (cur ? { ...cur, loading: true } : cur));
      sendFrame(frame, { silent: true });
    },
    [sendFrame]
  );

  const loadNewerHistory = useCallback(() => {
    const frame = newerPageRequest(historyWindowRef.current);
    if (!frame) return;
    setHistoryWindow((cur) => (cur ? { ...cur, loadingNewer: true } : cur));
    sendFrame(frame, { silent: true });
  }, [sendFrame]);

  const loadHistoryAround = useCallback(
    (seq: number) => {
      const win = historyWindowRef.current;
      if (!win || win.hostName || win.loadingNewer) return;
      setHistoryWindow((cur) => (cur ? { ...cur, loadingNewer: true } : cur));
      sendFrame(aroundRequest(win.sessionId, seq), { silent: true });
    },
    [sendFrame]
  );

  const loadLatestHistory = useCallback(() => {
    if (historyWindowRef.current?.hasNewer) loadHistoryAround(LATEST_SEQ);
  }, [loadHistoryAround]);

  const recheckConfig = useCallback(() => {
    sendFrame({ type: "list_config_issues" }, { silent: true });
  }, [sendFrame]);

  const openThreadModal = useCallback((mode: "thread" | "fork", worktree = false) => {
    setCreateThreadModal({ open: true, mode, worktree });
  }, []);

  const closeThreadModal = useCallback(() => {
    setCreateThreadModal((prev) => ({ ...prev, open: false }));
  }, []);

  const openDiffReview = useCallback(
    (sessionId: string, taskId: string | null = null) => {
      setDiffReview({
        sessionId,
        taskId,
        loading: true,
        prBusy: false,
        branch: "",
        baseBranch: "main",
        files: [],
        prUrl: null,
        draft: EMPTY_REVIEW_DRAFT,
      });
      sendFrame({ type: "get_review_draft", session_id: sessionId });
      const sent = sendFrame({ type: "worktree_diff_files", session_id: sessionId });
      if (!sent) {
        setDiffReview((prev) => (prev ? { ...prev, loading: false } : prev));
      }
    },
    [sendFrame]
  );

  const startDiffPr = useCallback(
    (sessionId: string, taskId: string | null, body: string | null) => {
      setDiffReview((prev) => (prev && prev.sessionId === sessionId ? { ...prev, prBusy: true } : prev));
      const sent = sendFrame({
        type: "open_worktree_pr",
        session_id: sessionId,
        task_id: taskId,
        title: null,
        body,
      });
      if (!sent) {
        setDiffReview((prev) => (prev && prev.sessionId === sessionId ? { ...prev, prBusy: false } : prev));
      }
    },
    [sendFrame]
  );

  const draftSaveTimerRef = useRef<number | null>(null);
  const pendingDraftRef = useRef<{ sessionId: string; draft: ReviewDraft } | null>(null);

  const flushReviewDraft = useCallback(() => {
    if (draftSaveTimerRef.current !== null) {
      window.clearTimeout(draftSaveTimerRef.current);
      draftSaveTimerRef.current = null;
    }
    const pending = pendingDraftRef.current;
    pendingDraftRef.current = null;
    if (pending) {
      sendFrame({ type: "save_review_draft", session_id: pending.sessionId, draft: pending.draft });
    }
  }, [sendFrame]);

  const updateReviewDraft = useCallback(
    (sessionId: string, draft: ReviewDraft, debounce = false) => {
      setDiffReview((prev) => (prev && prev.sessionId === sessionId ? { ...prev, draft } : prev));
      pendingDraftRef.current = { sessionId, draft };
      if (draftSaveTimerRef.current !== null) window.clearTimeout(draftSaveTimerRef.current);
      draftSaveTimerRef.current = null;
      if (debounce) {
        draftSaveTimerRef.current = window.setTimeout(flushReviewDraft, 600);
      } else {
        flushReviewDraft();
      }
    },
    [flushReviewDraft]
  );

  const closeDiffReview = useCallback(() => {
    flushReviewDraft();
    setDiffReview(null);
  }, [flushReviewDraft]);

  const refreshEvolution = useCallback((): boolean => {
    return sendFrame({ type: "list_evolution" });
  }, [sendFrame]);

  const setEvolutionOpen = useCallback(
    (v: boolean) => {
      setEvolutionOpenState(v);
      if (v) {
        setNavPanelOpen(false);
        sendFrame({ type: "list_evolution" }, { silent: true });
        sendFrame({ type: "get_auto_confirm" }, { silent: true });
      }
    },
    [sendFrame]
  );

  const setAutoConfirm = useCallback(
    (memory: boolean, evolution: boolean) => {
      const prevMemory = autoConfirmMemoryRef.current;
      const prevEvolution = autoConfirmEvolutionRef.current;
      const frame: ClientFrame = { type: "set_auto_confirm", memory, evolution };
      const sent = sendFrame(frame);
      if (sent) {
        autoConfirmMemoryRef.current = memory;
        autoConfirmEvolutionRef.current = evolution;
        setAutoConfirmMemory(memory);
        setAutoConfirmEvolution(evolution);
        if (memory !== prevMemory && evolution === prevEvolution) {
          showToast(`Memory auto-confirm → ${memory ? "ON" : "OFF"}`, true);
        } else if (evolution !== prevEvolution && memory === prevMemory) {
          showToast(`Evolution auto-confirm → ${evolution ? "ON" : "OFF"}`, true);
        } else {
          showToast(
            `Auto-confirm → Memory ${memory ? "ON" : "OFF"} · Evolution ${evolution ? "ON" : "OFF"}`,
            true
          );
        }
      }
    },
    [sendFrame, showToast]
  );

  const pendingForkParentRef = useRef<string | null>(null);
  const pendingRewindRef = useRef<{ sid: string; seq: number } | null>(null);

  const forkFromMessage = useCallback(
    (seq: number) => {
      const sid = activeSessionRef.current;
      if (!sid) {
        showToast("Select a local session first", false);
        return;
      }
      if (sendFrame({ type: "fork_session", session_id: sid, title: "", at_seq: seq })) {
        pendingForkParentRef.current = sid;
        showToast(`Forking from message #${seq}…`, true);
      }
    },
    [sendFrame, showToast]
  );

  const rewindToMessage = useCallback(
    (seq: number) => {
      const sid = activeSessionRef.current;
      if (!sid) {
        showToast("Select a local session first", false);
        return;
      }
      pendingRewindRef.current = { sid, seq };
      if (!sendFrame({ type: "list_checkpoints", session_id: sid })) {
        pendingRewindRef.current = null;
      }
    },
    [sendFrame, showToast]
  );

  const openRewindModal = useCallback(() => {
    const sid = activeSessionRef.current;
    if (!sid) {
      showToast("Select a local session first", false);
      return;
    }
    setCheckpoints([]);
    setCheckpointsLoading(true);
    setRewindPreview(null);
    setRewindOpen(true);
    const sent = sendFrame({ type: "list_checkpoints", session_id: sid });
    if (!sent) setCheckpointsLoading(false);
  }, [sendFrame, showToast]);

  const previewRewind = useCallback(
    (cp: Checkpoint) => {
      const preview: RewindPreviewState = {
        checkpointId: cp.id,
        label: cp.label,
        loading: true,
        workspace: "",
        files: [],
        error: null,
      };
      setRewindPreview(preview);
      const sent = sendFrame({
        type: "preview_rewind",
        session_id: cp.session_id,
        checkpoint_id: cp.id,
      });
      if (!sent) setRewindPreview({ ...preview, loading: false, error: "Not connected" });
    },
    [sendFrame]
  );

  const cancelRewindPreview = useCallback(() => setRewindPreview(null), []);

  const confirmRewind = useCallback(() => {
    const sid = activeSessionRef.current;
    const preview = rewindPreviewRef.current;
    if (!sid || !preview || preview.loading || preview.error) return;
    sendFrame({ type: "rewind_checkpoint", session_id: sid, checkpoint_id: preview.checkpointId });
  }, [sendFrame]);

  const undoRewind = useCallback(() => {
    const sid = activeSessionRef.current;
    if (!sid) {
      showToast("Select a local session first", false);
      return;
    }
    const last = lastRewindUndoRef.current;
    const backupRef = last && last.sessionId === sid ? last.ref : null;
    sendFrame({ type: "undo_rewind", session_id: sid, backup_ref: backupRef });
  }, [sendFrame, showToast]);

  const updateActiveBot = useCallback(
    (
      patch: { model?: string | null; effort?: ReasoningEffort; permissions?: PermissionMode },
      label: string
    ) => {
      const botId = activeBotRef.current;
      if (!botId) return;
      const spec: UpdateBotSpec = {};
      if ("model" in patch) spec.model = patch.model;
      if ("effort" in patch) spec.effort = patch.effort;
      if ("permissions" in patch) spec.permissions = patch.permissions;
      if (sendFrame({ type: "update_bot", bot_id: botId, spec })) {
        showToast(label, true);
      }
    },
    [sendFrame, showToast]
  );

  const requestEndpointModels = useCallback(
    (opts: {
      baseUrl?: string | null;
      apiKey?: string | null;
      botId?: string | null;
      refresh?: boolean;
    }) => {
      const baseUrl = (opts.baseUrl || "").trim();
      endpointModelsUrlRef.current = baseUrl;
      setEndpointModels((prev) => ({
        ...EMPTY_ENDPOINT_MODELS,
        baseUrl,
        models: prev.baseUrl === baseUrl ? prev.models : [],
        loading: true,
      }));
      const key = (opts.apiKey || "").trim();
      const sent = sendFrame(
        {
          type: "list_endpoint_models",
          base_url: baseUrl || null,
          api_key: key || null,
          bot_id: opts.botId || null,
          refresh: Boolean(opts.refresh),
        },
        { silent: true }
      );
      if (!sent) {
        setEndpointModels((prev) => ({ ...prev, loading: false, error: "Not connected to the daemon" }));
      }
    },
    [sendFrame]
  );

  const setBotApiKey = useCallback(
    (botId: string, apiKey: string): boolean =>
      sendFrame({ type: "set_bot_api_key", bot_id: botId, api_key: apiKey.trim() }),
    [sendFrame]
  );

  const createBotWithKey = useCallback(
    (spec: CreateBotSpec, apiKey: string | null): boolean => {
      const key = (apiKey || "").trim();
      pendingBotKeyRef.current = key ? { name: spec.name, key } : null;
      const ok = sendFrame({ type: "create_bot", spec });
      if (!ok) pendingBotKeyRef.current = null;
      return ok;
    },
    [sendFrame]
  );

  const setBotSandbox = useCallback(
    (
      botId: string,
      mode: SandboxMode,
      image: string | null = null,
      networkNone = false
    ): boolean => {
      const cleanImage = image?.trim() || null;
      const frame: ClientFrame = {
        type: "set_bot_sandbox",
        bot_id: botId,
        mode,
        image: cleanImage,
        network_none: Boolean(networkNone),
      };
      const sent = sendFrame(frame);
      if (sent) {
        setBotSandboxes((prev) => ({
          ...prev,
          [botId]: {
            bot_id: botId,
            mode,
            image: cleanImage,
            network_none: Boolean(networkNone),
          },
        }));
        showToast(
          mode === "off"
            ? "Bot sandbox disabled"
            : `Bot sandbox → ${mode}${networkNone ? " (network none)" : ""}`,
          true
        );
      }
      return sent;
    },
    [sendFrame, showToast]
  );

  const setHostAuth = useCallback(
    (hostId: string, authTokenEnv: string | null): boolean => {
      const clean = authTokenEnv?.trim() || null;
      const frame: ClientFrame = {
        type: "set_host_auth",
        host_id: hostId,
        auth_token_env: clean,
      };
      const sent = sendFrame(frame);
      if (sent) {
        setHostAuthByHost((prev) => ({ ...prev, [hostId]: clean }));
      }
      return sent;
    },
    [sendFrame]
  );

  const addHostWithAuth = useCallback(
    ({
      name,
      wsUrl,
      tailscaleName,
      authTokenEnv,
    }: {
      name: string;
      wsUrl: string;
      tailscaleName: string | null;
      authTokenEnv: string | null;
    }): boolean => {
      const cleanName = name.trim();
      const cleanUrl = wsUrl.trim();
      const cleanAuth = authTokenEnv?.trim() || null;
      if (!cleanName || !cleanUrl) return false;
      if (cleanAuth) {
        pendingHostAuthRef.current[`${cleanName}|${cleanUrl}`] = cleanAuth;
      }
      const sent = sendFrame({
        type: "add_host",
        name: cleanName,
        ws_url: cleanUrl,
        tailscale_name: tailscaleName?.trim() || null,
      });
      if (sent) {
        showToast("Remote host added", true);
      }
      return sent;
    },
    [sendFrame, showToast]
  );

  const approvePairingCode = useCallback(
    (code: string): boolean => {
      const frame: ClientFrame = { type: "approve_pairing_code", code };
      return sendFrame(frame);
    },
    [sendFrame]
  );

  const setIdentityOpen = useCallback(
    (v: boolean) => {
      setIdentityOpenState(v);
      if (v) sendFrame({ type: "list_identity_links" }, { silent: true });
    },
    [sendFrame]
  );

  const linkIdentities = useCallback(
    (raw: string): string | null => {
      const parsed = parseIdentities(raw);
      if (typeof parsed === "string") return parsed;
      const unique = new Set(parsed.map(identityKey));
      if (unique.size < 2) return "Link at least two different identities (e.g. telegram:123 slack:U0123)";
      return sendFrame({ type: "link_identities", identities: parsed }) ? null : "Not connected";
    },
    [sendFrame]
  );

  const unlinkIdentity = useCallback(
    (identity: IdentityRef): boolean => sendFrame({ type: "unlink_identity", identity }),
    [sendFrame]
  );

  const rejectPairingCode = useCallback(
    (code: string): boolean => {
      const frame: ClientFrame = { type: "reject_pairing_code", code };
      return sendFrame(frame);
    },
    [sendFrame]
  );

  const installLibrarySkill = useCallback(
    (sourceUrl: string, pinnedSha: string | null = null): boolean => {
      const cleanUrl = sourceUrl.trim();
      if (!cleanUrl) return false;
      const frame: ClientFrame = {
        type: "install_library_skill",
        source_url: cleanUrl,
        pinned_sha: pinnedSha?.trim() || null,
      };
      const sent = sendFrame(frame);
      if (sent) {
        showToast("Installing skill from source…", true);
      }
      return sent;
    },
    [sendFrame, showToast]
  );

  const refreshCatalog = useCallback(
    (): boolean => sendFrame({ type: "list_catalog" }, { silent: true }),
    [sendFrame]
  );

  const addCatalogRecipe = useCallback(
    (recipeId: string): boolean => {
      const sent = sendFrame({ type: "add_catalog_recipe", recipe_id: recipeId });
      if (sent) {
        sendFrame({ type: "list_library" }, { silent: true });
        sendFrame({ type: "list_library_meta" }, { silent: true });
        showToast(`Added ${recipeId} to the library`, true);
      }
      return sent;
    },
    [sendFrame, showToast]
  );

  const applyGalleryRecipes = useCallback(
    (botId: string, recipes: GalleryRecipe[]): number => {
      let created = 0;
      const existing = new Set(jobs.filter((j) => j.bot_id === botId).map((j) => j.name));
      for (const r of recipes) {
        if (existing.has(r.id)) continue;
        const sent = sendFrame({
          type: "create_job",
          spec: {
            bot_id: botId,
            name: r.id,
            kind: r.kind,
            spec: r.spec,
            prompt: r.prompt,
            target: "thread",
            action: r.action ?? { kind: "bot_prompt" },
            pre_check_cmd: r.pre_check_cmd ?? null,
            delivery: r.delivery,
            use_local_tz: true,
          },
        });
        if (sent) created += 1;
      }
      const kept = recipes.length - created;
      if (created > 0 || kept > 0) {
        const parts = [];
        if (created > 0) parts.push(`Created ${created} routine${created === 1 ? "" : "s"}`);
        if (kept > 0) parts.push(`${kept} already there`);
        showToast(parts.join(" · "), true);
      }
      return created;
    },
    [jobs, sendFrame, showToast]
  );

  const curateLibraryItem = useCallback(
    (
      itemId: string,
      patch: { pinned?: boolean | null; archived?: boolean | null }
    ): boolean => {
      const frame: ClientFrame = {
        type: "curate_library_item",
        item_id: itemId,
        pinned: patch.pinned ?? null,
        archived: patch.archived ?? null,
      };
      return sendFrame(frame);
    },
    [sendFrame]
  );

  const getJobScratch = useCallback(
    (jobId: string): boolean => {
      setJobScratchLoading((prev) => ({ ...prev, [jobId]: true }));
      const frame: ClientFrame = { type: "get_job_scratch", job_id: jobId };
      const sent = sendFrame(frame);
      if (!sent) {
        setJobScratchLoading((prev) => ({ ...prev, [jobId]: false }));
      }
      return sent;
    },
    [sendFrame]
  );

  const updateJobScratch = useCallback(
    (jobId: string, scratch: string): boolean => {
      const frame: ClientFrame = {
        type: "update_job_scratch",
        job_id: jobId,
        scratch,
      };
      const sent = sendFrame(frame);
      if (sent) {
        setJobScratches((prev) => ({ ...prev, [jobId]: scratch }));
        showToast("Job scratchpad saved", true);
      }
      return sent;
    },
    [sendFrame, showToast]
  );

  const listJobRuns = useCallback(
    (jobId: string | null = null, limit = 50): boolean => {
      const frame: ClientFrame = {
        type: "list_job_runs",
        job_id: jobId,
        limit,
      };
      return sendFrame(frame);
    },
    [sendFrame]
  );

  const runJobNow = useCallback(
    (jobId: string): boolean => {
      const frame: ClientFrame = { type: "run_job_now", job_id: jobId };
      const sent = sendFrame(frame);
      if (sent) {
        const job = jobsRef.current.find((j) => j.id === jobId);
        showToast(`Running ${job?.name || "routine"}…`, true);
      }
      return sent;
    },
    [sendFrame, showToast]
  );

  const updateJob = useCallback(
    (jobId: string, spec: UpdateJobSpec): boolean => {
      const frame: ClientFrame = {
        type: "update_job",
        job_id: jobId,
        spec,
      };
      return sendFrame(frame);
    },
    [sendFrame]
  );

  const submitJob = useCallback(
    (frame: ClientFrame, match: (job: Job) => boolean): Promise<Job> =>
      new Promise<Job>((resolve, reject) => {
        const entry: PendingJobSubmit = {
          match,
          resolve,
          reject,
          timer: 0,
        };
        const drop = () => {
          pendingJobSubmitsRef.current = pendingJobSubmitsRef.current.filter((p) => p !== entry);
        };
        entry.timer = window.setTimeout(() => {
          drop();
          reject(new Error("No reply from the daemon"));
        }, JOB_SUBMIT_TIMEOUT_MS);
        pendingJobSubmitsRef.current = [...pendingJobSubmitsRef.current, entry];
        if (!sendFrame(frame, { silent: true })) {
          window.clearTimeout(entry.timer);
          drop();
          reject(new Error("Disconnected from daemon"));
        }
      }),
    [sendFrame]
  );

  const openRemind = useCallback((draft?: Partial<RemindDraft>) => {
    setRemindDraft({ when: draft?.when ?? "", text: draft?.text ?? "" });
  }, []);

  const closeRemind = useCallback(() => setRemindDraft(null), []);

  const openSendToChannel = useCallback((text: string) => setSendToChannelDraft(text), []);
  const closeSendToChannel = useCallback(() => setSendToChannelDraft(null), []);
  const sendToChannel = useCallback(
    (target: string, text: string, file?: string | null): boolean =>
      sendFrame({
        type: "send_to_channel",
        target,
        text,
        file: file?.trim() || null,
        bot_id: activeBotRef.current ?? null,
      }),
    [sendFrame]
  );

  const setKanbanContract = useCallback(
    (taskId: string, completionContract: string | null): boolean => {
      const clean = completionContract?.trim() || null;
      const frame: ClientFrame = {
        type: "set_kanban_contract",
        task_id: taskId,
        completion_contract: clean,
      };
      const sent = sendFrame(frame);
      if (sent) {
        setKanbanContracts((prev) => {
          const next = { ...prev };
          if (clean) next[taskId] = clean;
          else delete next[taskId];
          return next;
        });
        showToast(
          clean ? `CI contract → ${clean}` : "CI completion contract cleared",
          true
        );
      }
      return sent;
    },
    [sendFrame, showToast]
  );

  const interruptActive = useCallback(() => {
    if (activeRemoteRef.current?.sessionId) {
      sendFrame({
        type: "remote_interrupt",
        host_name: activeRemoteRef.current.hostName,
        session_id: activeRemoteRef.current.sessionId,
      });
    } else if (activeSessionRef.current) {
      sendFrame({ type: "interrupt", session_id: activeSessionRef.current });
    }
  }, [sendFrame]);

  const respondPermission = useCallback(
    (requestId: string, behavior: PermissionBehavior) => {
      let sent = false;
      if (activeRemoteRef.current?.sessionId) {
        sent = sendFrame({
          type: "remote_respond_permission",
          host_name: activeRemoteRef.current.hostName,
          session_id: activeRemoteRef.current.sessionId,
          request_id: requestId,
          behavior,
        });
      } else if (activeSessionRef.current) {
        sent = sendFrame({
          type: "respond_permission",
          session_id: activeSessionRef.current,
          request_id: requestId,
          behavior,
        });
      }
      if (sent) {
        setPendingPermissions((prev) => removePermission(prev, requestId));
      }
    },
    [sendFrame]
  );

  const answerQuestion = useCallback(
    (requestId: string, answers: Record<string, string>) => {
      let sent = false;
      if (activeRemoteRef.current?.sessionId) {
        sent = sendFrame({
          type: "remote_answer_question",
          host_name: activeRemoteRef.current.hostName,
          session_id: activeRemoteRef.current.sessionId,
          request_id: requestId,
          answers,
        });
      } else if (activeSessionRef.current) {
        sent = sendFrame({
          type: "answer_question",
          session_id: activeSessionRef.current,
          request_id: requestId,
          answers,
        });
      }
      if (sent) {
        setPendingPermissions((prev) => removePermission(prev, requestId));
      }
    },
    [sendFrame]
  );

  const sendChatInput = useCallback(
    (rawText: string, attachments: Attachment[]): boolean => {
      const trimmed = rawText.trim();
      if (!trimmed && attachments.length === 0) return false;

      // Room message
      if (activeRoomRef.current) {
        return sendFrame({
          type: "send_room_message",
          room_id: activeRoomRef.current,
          text: trimmed,
        });
      }

      // Subagent & background task list (works for local and remote sessions)
      if (attachments.length === 0 && /^\/tasks(\s|$)/i.test(trimmed)) {
        setTasksDialogOpen(true);
        return true;
      }

      // `@bot@host message` to a registered peer goes through the hub.
      if (attachments.length === 0) {
        const addr = hubAddress(trimmed, hubRef.current.knownHosts);
        if (addr) return hubRef.current.send(`${addr.target.bot}@${addr.target.host}`, addr.body);
      }

      // Remote host message
      if (activeRemoteRef.current) {
        const rem = activeRemoteRef.current;
        if (rem.sessionId) {
          return sendFrame({
            type: "remote_send_message",
            host_name: rem.hostName,
            session_id: rem.sessionId,
            delivery_id: uuidv4(),
            text: trimmed,
          });
        }
        return sendFrame({
          type: "send_remote_message",
          host_name: rem.hostName,
          bot_name: rem.botName,
          text: trimmed,
        });
      }

      const sid = activeSessionRef.current;
      const bid = activeBotRef.current;

      // Always intercept /clear (even if attachments were staged) so it never sends as chat text
      const firstToken = trimmed.split(/\s+/)[0]?.toLowerCase();
      if (firstToken === "/clear") {
        if (!sid) {
          showToast("Select a local session first", false);
          return true;
        }
        const frame: ClientFrame = { type: "clear_session", session_id: sid };
        if (sendFrame(frame)) {
          setLiveText("");
          setLiveThinking("");
          setIsStreaming(false);
          setPendingPermissions([]);
          setWithdrawnPermissions([]);
          setSessionModel(null);
          showToast("Context cleared", true);
        }
        return true;
      }

      // Local Hespa slash commands
      if (trimmed.startsWith("/") && attachments.length === 0) {
        const spaceIdx = trimmed.indexOf(" ");
        const cmd = (spaceIdx === -1 ? trimmed : trimmed.slice(0, spaceIdx)).toLowerCase();
        const arg = spaceIdx === -1 ? "" : trimmed.slice(spaceIdx + 1).trim();

        if (cmd === "/kanban") { setActiveView("kanban"); return true; }
        if (cmd === "/epic") {
          const sub = arg.split(/\s+/, 1)[0]?.toLowerCase() || "";
          const rest = arg.slice(sub.length).trim() || null;
          if (sub === "report" || sub === "digest") {
            setActiveView("kanban");
            openKanbanShipDialog("report", rest);
            return true;
          }
          if (sub === "settings" || sub === "config") {
            setActiveView("kanban");
            openKanbanShipDialog("settings", rest);
            return true;
          }
          // Anything else is an epic spec (handled below with the active bot).
        }
        if (cmd === "/playbooks" || cmd === "/playbook") { setActiveView("playbooks"); return true; }
        if (cmd === "/hooks" || cmd === "/hook") { setActiveView("hooks"); return true; }
        if (cmd === "/maintenance" || cmd === "/retention") {
          maintenance.setMaintenanceOpen(true);
          return true;
        }
        if (cmd === "/config-issues" || cmd === "/config-check") {
          setConfigIssuesOpen(true);
          sendFrame({ type: "list_config_issues" }, { silent: true });
          return true;
        }
        if (cmd === "/memory") {
          setActiveView("memory");
          const [sub, fmt] = arg.toLowerCase().split(/\s+/);
          if (sub === "review") {
            sendFrame({ type: "review_memory", bot_id: null });
          } else if (sub === "export") {
            sendFrame({
              type: "export_memory",
              bot_id: null,
              include_invalidated: true,
              format: fmt === "json" ? "json" : "markdown",
            });
          }
          return true;
        }
        if (cmd === "/remember") {
          if (!arg) {
            showToast("Usage: /remember <subject> | <predicate> | <object> or /remember <note>", false);
            return true;
          }
          let subject = "user";
          let predicate = "note";
          let object = arg;
          if (arg.includes("|")) {
            const parts = arg.split("|").map((p) => p.trim());
            const rest = parts.slice(2).join(" | ").trim();
            if (parts.length < 3 || !parts[0] || !parts[1] || !rest) {
              showToast("Usage: /remember <subject> | <predicate> | <object>", false);
              return true;
            }
            subject = parts[0];
            predicate = parts[1];
            object = rest;
          }
          sendFrame({
            type: "remember_memory",
            spec: {
              bot_id: bid || null,
              subject,
              predicate,
              object,
              source_session_id: sid || null,
              epistemic: "confirmed",
            },
          });
          return true;
        }
        if (cmd === "/jobs" || cmd === "/routines" || cmd === "/routine") {
          setActiveView("jobs");
          return true;
        }
        if (cmd === "/remind") {
          // `/remind <when> | <text>` prefills both fields; anything else prefills the text.
          const sep = arg.indexOf("|");
          if (sep >= 0) {
            openRemind({ when: arg.slice(0, sep).trim(), text: arg.slice(sep + 1).trim() });
          } else {
            openRemind({ text: arg });
          }
          return true;
        }
        if (cmd === "/library") { setActiveView("library"); return true; }
        if (cmd === "/catalog") {
          setLibraryCatalogRequested(true);
          setActiveView("library");
          return true;
        }
        if (cmd === "/recipes" || cmd === "/gallery") {
          setRecipesOpen(true);
          return true;
        }
        if (cmd === "/evolve" || cmd === "/evolution") {
          setEvolutionOpenState(true);
          setNavPanelOpen(false);
          refreshEvolution();
          return true;
        }
        if (cmd === "/knowledge" || cmd === "/docs") { setActiveView("knowledge"); return true; }
        if (cmd === "/audit") { setActiveView("audit"); return true; }
        if (cmd === "/quota") { setActiveView("quota"); return true; }
        if (cmd === "/image") {
          const images = collectTimelineImages(timelineItemsRef.current, activeSessionRef.current);
          const latest = images[images.length - 1];
          if (latest) {
            setLightbox(latest);
          } else {
            showToast("No images in this thread", false);
          }
          return true;
        }
        if (cmd === "/channels") {
          setChannelsOpen(true);
          return true;
        }
        if (cmd === "/identity" || cmd === "/identities") {
          const [sub, ...rest] = arg.split(/\s+/).filter(Boolean);
          const action = (sub ?? "").toLowerCase();
          if (action === "link") {
            const err = linkIdentities(rest.join(" "));
            showToast(err ?? "Linking identities…", err === null);
            if (err === null) setIdentityOpen(true);
          } else if (action === "unlink") {
            const parsed = rest.length === 1 ? parseIdentity(rest[0]) : "Usage: /identity unlink telegram:123";
            if (typeof parsed === "string") showToast(parsed, false);
            else {
              unlinkIdentity(parsed);
              setIdentityOpen(true);
            }
          } else if (!action || action === "list") {
            setIdentityOpen(true);
          } else {
            showToast("Usage: /identity [link telegram:123 slack:U0123 …|unlink telegram:123]", false);
          }
          return true;
        }
        if (cmd === "/inbox" || cmd === "/pairing") {
          setInboxTab(cmd === "/pairing" ? "pairing" : "postfach");
          setInboxOpen(true);
          sendFrame({ type: "list_pairing_codes" }, { silent: true });
          return true;
        }
        if (cmd === "/sandbox" && bid) {
          const modeArg = arg.toLowerCase();
          if (modeArg === "off" || modeArg === "docker" || modeArg === "podman") {
            const cur = botSandboxes[bid];
            setBotSandbox(bid, modeArg, cur?.image ?? null, cur?.network_none ?? false);
          } else {
            const bot = botsRef.current.find((b) => b.id === bid);
            if (bot) setEditingBot(bot);
          }
          return true;
        }
        if (cmd === "/diff" || cmd === "/merge" || cmd === "/discard") {
          const cur = sid && bid ? (sessionsByBotRef.current[bid] || []).find((x) => x.id === sid) : undefined;
          if (!sid || !cur?.worktree_path) {
            showToast("The active thread has no Git worktree", false);
            return true;
          }
          const label = cur.title || "this worktree";
          if (cmd === "/diff") {
            openDiffReview(sid);
          } else if (cmd === "/merge") {
            const rebase = arg.toLowerCase() === "rebase";
            confirmAction({
              title: rebase ? "Rebase & Merge Worktree" : "Merge Worktree",
              description: `${rebase ? "Rebase and merge" : "Merge"} the worktree branch of "${label}" into its base branch and remove the worktree?`,
              confirmLabel: rebase ? "Rebase & Merge" : "Merge",
              onConfirm: () => {
                sendFrame({
                  type: "worktree_action",
                  session_id: sid,
                  action: rebase ? "rebase_merge" : "merge",
                });
              },
            });
          } else {
            confirmAction({
              title: "Discard Worktree",
              description: `Permanently discard all uncommitted changes and delete the Git worktree for "${label}"?`,
              confirmLabel: "Discard Worktree",
              destructive: true,
              onConfirm: () => {
                sendFrame({ type: "worktree_action", session_id: sid, action: "discard" });
              },
            });
          }
          return true;
        }
        if (cmd === "/epic") {
          if (!arg || !bid) {
            setActiveView("kanban");
            if (!arg) showToast("Usage: /epic <spec>, /epic report [board] or /epic settings [board]", false);
            return true;
          }
          sendFrame({
            type: "plan_epic",
            bot_id: bid,
            coder_bot_id: bid,
            reviewer_bot_id: null,
            board: kanbanBoardRef.current || null,
            spec: arg,
          });
          return true;
        }
        if (cmd === "/room" || cmd === "/rooms") {
          const wanted = arg.replace(/^#/, "").toLowerCase();
          const match = wanted ? rooms.find((r) => r.name.toLowerCase() === wanted) : undefined;
          if (match) {
            selectRoom(match.id);
          } else if (rooms.length === 0) {
            setCreateRoomOpen(true);
          } else {
            if (wanted) showToast(`No War-Room named #${wanted}`, false);
            setPaletteOpen(true);
          }
          return true;
        }
        if (cmd === "/hub") {
          if (!arg) {
            hubRef.current.setHubOpen(true);
            return true;
          }
          const ws = arg.search(/\s/);
          const head = ws === -1 ? arg : arg.slice(0, ws);
          const body = ws === -1 ? "" : arg.slice(ws + 1).trim();
          if (!body) {
            showToast("Usage: /hub bot@host <message>", false);
            return true;
          }
          return hubRef.current.send(head, body);
        }
        if (cmd === "/hosts" || cmd === "/host") {
          sendFrame({ type: "list_hosts" }, { silent: true });
          if (remoteHosts.length === 0) {
            setAddHostOpen(true);
          } else {
            setNavPanelOpen(true);
            showToast(`${remoteHosts.length} remote host(s) under Remote Hosts in the navigation panel`, true);
          }
          return true;
        }
        if (cmd === "/help" || cmd === "/?") {
          setShortcutsOpen(true);
          return true;
        }
        if (cmd === "/copy") {
          const items = timelineItemsRef.current;
          let reply: string | null = null;
          for (let i = items.length - 1; i >= 0; i--) {
            const it = items[i];
            if (it.kind === "assistant" && it.text.trim()) {
              reply = it.text;
              break;
            }
          }
          if (!reply) {
            showToast("No reply to copy", false);
          } else {
            void copyToClipboard(reply).then((ok) =>
              showToast(ok ? "Copied last reply" : "Clipboard unavailable", ok)
            );
          }
          return true;
        }
        if (cmd === "/rewind") {
          if (arg.toLowerCase() === "undo") undoRewind();
          else openRewindModal();
          return true;
        }
        if (cmd === "/search") {
          setSearchOpen(true);
          if (arg) runHistorySearch(arg, null);
          return true;
        }
        if (cmd === "/update" || cmd === "/updates" || cmd === "/upgrade") {
          const sub = arg.toLowerCase();
          if (sub === "check") {
            selfUpdate.checkForUpdate();
          } else if (sub === "now" || sub === "apply" || sub === "install") {
            selfUpdate.applyUpdate();
          }
          selfUpdate.setUpdatesOpen(true);
          return true;
        }
        if (cmd === "/onboard" || cmd === "/setup") {
          setOnboardingOpen(true);
          return true;
        }
        if (cmd === "/theme") {
          const normalized = arg.trim().toLowerCase();
          const aliased =
            normalized === "neutral"
              ? "dark"
              : normalized === "oled"
                ? "obsidian"
                : normalized;
          const matched = THEME_MODES.find((t) => t.id === aliased);
          if (matched) {
            setTheme(matched.id);
            showToast(`Theme → ${matched.label}`, true);
          } else {
            toggleTheme();
          }
          return true;
        }
        if (cmd === "/worktree") {
          if (arg && bid) {
            sendFrame({ type: "create_thread", bot_id: bid, title: arg, worktree: true });
          } else {
            openThreadModal("thread", true);
          }
          return true;
        }
        if (cmd === "/fork") {
          if (arg && sid) {
            sendFrame({ type: "fork_session", session_id: sid, title: arg });
          } else {
            openThreadModal("fork", false);
          }
          return true;
        }
        if (cmd === "/pin" && sid && bid) {
          const cur = (sessionsByBotRef.current[bid] || []).find((x) => x.id === sid);
          pinSession(sid, !(cur?.pinned ?? false));
          return true;
        }
        if (cmd === "/archive" && sid && bid) {
          const cur = (sessionsByBotRef.current[bid] || []).find((x) => x.id === sid);
          if (cur?.kind === "main") {
            showToast("Main session cannot be archived", false);
          } else {
            archiveSession(sid, !(cur?.archived ?? false));
          }
          return true;
        }
        if (cmd === "/rename" && sid) {
          if (!arg) {
            showToast("Usage: /rename <new title>", false);
          } else {
            renameSession(sid, arg);
          }
          return true;
        }
        if (cmd === "/delete" && sid && bid) {
          const cur = (sessionsByBotRef.current[bid] || []).find((x) => x.id === sid);
          if (cur?.kind === "main") {
            showToast("Main session cannot be deleted", false);
          } else {
            confirmAction({
              title: `Delete Thread "${cur?.title || "Thread"}"`,
              description: "Delete this thread and its stored message history?",
              confirmLabel: "Delete Thread",
              destructive: true,
              onConfirm: () => deleteSession(sid),
            });
          }
          return true;
        }
        if (cmd === "/model") {
          if (!arg) {
            showToast("Usage: /model <default | model-id>", false);
            return true;
          }
          const val = arg.toLowerCase() === "default" ? null : arg;
          const bot = botsRef.current.find((b) => b.id === bid);
          const discovered = bot ? modelsForEngine(enginesRef.current, bot.engine) : [];
          const matched = val
            ? discovered.find(
                (m) =>
                  m.id.toLowerCase() === val.toLowerCase() ||
                  m.display_name.toLowerCase() === val.toLowerCase()
              )
            : null;
          const resolvedId = matched ? matched.id : val;
          const label = matched ? formatModelOption(matched) : resolvedId ?? "default";
          updateActiveBot({ model: resolvedId }, `Model → ${label}`);
          return true;
        }
        if (cmd === "/effort" && arg) {
          updateActiveBot({ effort: arg as ReasoningEffort }, `Effort → ${arg}`);
          return true;
        }
        if (cmd === "/mode" && arg) {
          const map: Record<string, PermissionMode> = {
            bypass: "bypassPermissions",
            bypasspermissions: "bypassPermissions",
            acceptedits: "acceptEdits",
            plan: "plan",
            manual: "manual",
            dontask: "dontAsk",
            auto: "auto",
          };
          const mode = map[arg.toLowerCase()];
          if (mode) {
            updateActiveBot({ permissions: mode }, `Mode → ${mode}`);
            return true;
          }
        }
        if (cmd === "/steer" || cmd === "/queue") {
          const targetMode: InboxMode = cmd === "/steer" ? "steer" : "queue";
          if (!arg) {
            setInboxMode(targetMode);
            showToast(
              targetMode === "steer"
                ? "Send mode → steer (mid-turn on Claude Code and Codex)"
                : "Send mode → queue",
              true
            );
            return true;
          }
          if (!sid) {
            showToast("Select a bot thread first", false);
            return false;
          }
          const deliveryId = uuidv4();
          const sent = sendFrame({
            type: "send_message",
            session_id: sid,
            delivery_id: deliveryId,
            text: arg,
            mode: targetMode,
            attachments: [],
          });
          if (sent) noteRunningSend(bid, sid, deliveryId, targetMode);
          return sent;
        }
        if (cmd === "/goal" && sid) {
          if (!arg) {
            setGoalModalOpen(true);
          } else if (arg === "status") {
            sendFrame({ type: "goal_action", session_id: sid, action: { kind: "status" } });
          } else if (arg === "pause" || arg === "resume" || arg === "clear") {
            sendFrame({ type: "goal_action", session_id: sid, action: { kind: arg } });
          } else {
            sendFrame({
              type: "set_goal",
              session_id: sid,
              objective: arg,
              contract: {},
              subgoals: [],
              quality_gates: [],
              max_turns: 20,
            });
          }
          return true;
        }
        if (cmd === "/loop" && sid) {
          if (!arg) {
            setLoopModalOpen(true);
          } else if (arg === "pause" || arg === "resume" || arg === "stop" || arg === "status") {
            sendFrame({
              type: "loop_action",
              session_id: sid,
              action: arg as "status" | "pause" | "resume" | "stop",
            });
          } else {
            sendFrame({
              type: "set_loop",
              session_id: sid,
              prompt: arg,
              interval_secs: null,
              max_ticks: 50,
            });
          }
          return true;
        }
        if (cmd === "/btw" && sid && arg) {
          setBtwState({ question: arg, answer: "", loading: true, error: null });
          const sent = sendFrame({ type: "ask_btw", session_id: sid, question: arg });
          if (!sent) {
            setBtwState({
              question: arg,
              answer: "",
              loading: false,
              error: "Disconnected from daemon",
            });
          }
          return true;
        }
        if (cmd === "/bg" && bid && arg) {
          sendFrame({ type: "run_background", bot_id: bid, prompt: arg, title: null });
          return true;
        }
        if (cmd === "/handoff" && sid && arg) {
          const [targetRaw = "", chatId] = arg.split(/\s+/).filter(Boolean);
          const t = targetRaw.toLowerCase();
          const target: HandoffTarget | null =
            t === "telegram" || t === "tg"
              ? "telegram"
              : t === "discord" || t === "dc"
                ? "discord"
                : t === "slack"
                  ? "slack"
                  : null;
          if (!target) {
            showToast("Usage: /handoff telegram|discord|slack [chat_id]", false);
            return true;
          }
          sendFrame({ type: "handoff_session", session_id: sid, target, chat_id: chatId ?? null });
          return true;
        }
        if (cmd === "/send") {
          let reply: string | null = null;
          const items = timelineItemsRef.current;
          for (let i = items.length - 1; i >= 0; i--) {
            const it = items[i];
            if (it.kind === "assistant" && it.text.trim()) {
              reply = it.text;
              break;
            }
          }
          if (!arg) {
            openSendToChannel(reply ?? "");
            return true;
          }
          const parsed = parseSendCommand(arg);
          if (!parsed) {
            showToast(
              "Usage: /send telegram|discord|slack|matrix|signal|email[:chat] [--file <path>] [text]",
              false
            );
            return true;
          }
          // With a file the text is optional; without one it defaults to the last reply.
          const text = parsed.text || (parsed.file ? "" : reply);
          if (!text && !parsed.file) {
            showToast("Nothing to send: no reply yet", false);
            return true;
          }
          if (sendToChannel(parsed.target, text ?? "", parsed.file))
            showToast(`Sending to ${parsed.target}…`, true);
          return true;
        }
        if (cmd === "/save" && sid) {
          const fmt: ExportFormat =
            arg.toLowerCase() === "json"
              ? "json"
              : arg.toLowerCase() === "html"
                ? "html"
                : "markdown";
          sendFrame({ type: "export_session", session_id: sid, format: fmt, redact_secrets: true });
          return true;
        }
      }

      if (!sid) {
        showToast("Select a bot thread first", false);
        return false;
      }

      const deliveryId = uuidv4();
      const sent = sendFrame({
        type: "send_message",
        session_id: sid,
        delivery_id: deliveryId,
        text: trimmed,
        mode: inboxMode,
        attachments: attachments.map((a) =>
          a.kind === "image"
            ? { kind: "image", path: a.path, media_type: a.media_type }
            : {
                kind: "file",
                path: a.path,
                filename: a.filename,
                media_type: a.media_type,
                size_bytes: a.size_bytes,
              }
        ),
      });
      if (sent) noteRunningSend(bid, sid, deliveryId, inboxMode);
      return sent;
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps -- lists the stable members used, not the whole hook objects
    [
      archiveSession,
      botSandboxes,
      confirmAction,
      deleteSession,
      inboxMode,
      linkIdentities,
      maintenance.setMaintenanceOpen,
      noteRunningSend,
      openDiffReview,
      openKanbanShipDialog,
      openRemind,
      openRewindModal,
      undoRewind,
      openSendToChannel,
      openThreadModal,
      pinSession,
      refreshEvolution,
      remoteHosts.length,
      renameSession,
      rooms,
      runHistorySearch,
      selectRoom,
      selfUpdate.applyUpdate,
      selfUpdate.checkForUpdate,
      selfUpdate.setUpdatesOpen,
      sendFrame,
      sendToChannel,
      setActiveView,
      setBotSandbox,
      setIdentityOpen,
      setTheme,
      showToast,
      toggleTheme,
      unlinkIdentity,
      updateActiveBot,
    ]
  );

  // WebSocket lifecycle
  useEffect(() => {
    let closed = false;
    let backoff = 1000;
    let reconnectTimer: number | null = null;
    let pingTimer: number | null = null;

    /** Applies a live event; `inTimeline = false` keeps it out of the timeline and the
     * live stream (a window around an older message is shown). */
    const applyLiveEvent = (ev: SessionEvent, inTimeline = true) => {
      const fx = inspectEventEffects(ev);

      if (inTimeline && fx.mutatesTimeline) {
        setTimelineItems((prev) => appendEventToTimeline(prev, ev));
      }
      if (inTimeline && (fx.liveDeltaText || fx.clearLiveText)) {
        setLiveText((t) => nextLiveBuffer(t, fx.liveDeltaText, fx.clearLiveText));
      }
      if (inTimeline && (fx.liveDeltaThinking || fx.clearLiveThinking)) {
        setLiveThinking((t) => nextLiveBuffer(t, fx.liveDeltaThinking, fx.clearLiveThinking));
      }
      if (inTimeline && (fx.liveDeltaText || fx.liveDeltaThinking || fx.endStream)) {
        setIsStreaming((s) => nextIsStreaming(s, fx));
      }

      if (fx.permReq) {
        const req = fx.permReq;
        setPendingPermissions((ps) => addPendingPermission(ps, req));
      }
      if (fx.permResolvedId) {
        const rid = fx.permResolvedId;
        setPendingPermissions((ps) => removePermission(ps, rid));
      }
      if (fx.permCancelled) {
        const { requestId, reason } = fx.permCancelled;
        const shown = pendingPermissionsRef.current.find((x) => x.request_id === requestId);
        setPendingPermissions((ps) => removePermission(ps, requestId));
        if (shown) {
          setWithdrawnPermissions((ws) => withdrawPermission(ws, shown, reason));
        }
      }
      if (fx.sessionInit) {
        if (fx.sessionInit.model) setSessionModel(fx.sessionInit.model);
        if (fx.sessionInit.slash_commands?.length) {
          setSlashCommands(fx.sessionInit.slash_commands);
        }
      }
      if (fx.rateLimit) setRateLimit(fx.rateLimit);
      if (affectsTaskState(ev.payload.kind)) {
        setTasksBySession((prev) => {
          const cur = prev[ev.session_id] ?? EMPTY_TASKS_STATE;
          const next = reduceTaskState(cur, ev, true);
          return next === cur ? prev : { ...prev, [ev.session_id]: next };
        });
      }
    };

    const foldReplayTasks = (sid: string, evs: SessionEvent[]) => {
      if (!evs.length) return;
      setTasksBySession((prev) => {
        const cur = prev[sid] ?? EMPTY_TASKS_STATE;
        const next = foldTaskState(evs, cur);
        return next === cur ? prev : { ...prev, [sid]: next };
      });
    };

    const handleFrame = (msg: ServerFrame) => {
      switch (msg.type) {
        case "hello_ack": {
          setHostName(String(msg.host_name || "localhost"));
          setDaemonVersion(String(msg.daemon_version || "0.4.0"));
          noteDaemonVersion(msg.daemon_version);
          if (Array.isArray(msg.engines)) setEngines(msg.engines);
          if (Array.isArray(msg.active_goals)) {
            setGoalsBySession(indexBy(msg.active_goals, (g) => g.session_id));
          }
          if (Array.isArray(msg.active_loops)) {
            setLoopsBySession(indexBy(msg.active_loops, (l) => l.session_id));
          }
          if (typeof msg.kanban_open_count === "number") {
            setKanbanOpenCount(msg.kanban_open_count);
          }
          setConfigIssues(Array.isArray(msg.config_issues) ? (msg.config_issues) : []);
          sendFrame({ type: "list_bots" }, { silent: true });
          sendFrame({ type: "list_rooms" }, { silent: true });
          sendFrame({ type: "list_hosts" }, { silent: true });
          sendFrame({ type: "list_remote_bots" }, { silent: true });
          sendFrame({ type: "list_postfach", unread_only: false }, { silent: true });
          sendFrame({ type: "list_proposals" }, { silent: true });
          sendFrame({ type: "get_quota_stats" }, { silent: true });
          sendFrame({ type: "list_bot_sandboxes" }, { silent: true });
          sendFrame({ type: "list_pairing_codes" }, { silent: true });
          sendFrame({ type: "list_channels" }, { silent: true });
          sendFrame({ type: "list_library_meta" }, { silent: true });
          sendFrame({ type: "list_kanban", board: null }, { silent: true });
          sendFrame({ type: "list_kanban_contracts" }, { silent: true });
          sendFrame({ type: "list_kanban_plans" }, { silent: true });
          sendFrame({ type: "list_evolution" }, { silent: true });
          sendFrame({ type: "get_auto_confirm" }, { silent: true });
          onCockpitHello();

          // Re-subscribe active local session, remote stream, or War-Room on reconnect!
          if (activeSessionRef.current) {
            const sid = activeSessionRef.current;
            // A window around an older message is not contiguous with the live tail:
            // start over at the tail instead of continuing after the last live event.
            const afterSeq = historyWindowRef.current?.hasNewer ? 0 : lastEventSeqRef.current;
            incrementalReplaySessionRef.current = afterSeq > 0 ? sid : null;
            sendFrame(
              { type: "subscribe", session_id: sid, after_seq: afterSeq, tail: HISTORY_TAIL },
              { silent: true }
            );
          }
          if (activeRemoteRef.current) {
            const rem = activeRemoteRef.current;
            if (rem.sessionId) {
              const afterSeq = lastRemoteEventSeqRef.current;
              incrementalRemoteSessionRef.current = afterSeq > 0 ? rem.sessionId : null;
              sendFrame(
                {
                  type: "remote_subscribe",
                  host_name: rem.hostName,
                  session_id: rem.sessionId,
                  after_seq: afterSeq,
                  tail: HISTORY_TAIL,
                },
                { silent: true }
              );
            } else {
              sendFrame(
                {
                  type: "remote_list_sessions",
                  host_name: rem.hostName,
                  bot_id: rem.botId,
                },
                { silent: true }
              );
            }
          }
          if (activeRoomRef.current) {
            sendFrame(
              { type: "list_room_messages", room_id: activeRoomRef.current },
              { silent: true }
            );
          }
          if (activeViewRef.current !== "chat") {
            refreshView(activeViewRef.current);
          }
          break;
        }
        case "bots": {
          const list = msg.bots || [];
          setBots(list);
          botsRef.current = list;
          sessionsLoadedRef.current = new Set();
          if (list.length === 0 && pendingRouteRef.current?.kind !== "room") {
            pendingRouteRef.current = null;
          }
          if (!onboardingCheckedRef.current) {
            onboardingCheckedRef.current = true;
            if (list.length === 0) {
              let dismissed: boolean;
              try {
                dismissed = localStorage.getItem("hespa_onboarding_dismissed") === "1";
              } catch {
                dismissed = false;
              }
              if (!dismissed) {
                setOnboardingOpen(true);
              }
            }
          }
          for (const b of list) {
            sendFrame({ type: "list_sessions", bot_id: b.id }, { silent: true });
          }
          break;
        }
        case "endpoint_models": {
          // Only the list for the endpoint currently shown (an empty ref accepts any).
          const wanted = endpointModelsUrlRef.current;
          if (wanted && msg.base_url !== wanted && !msg.base_url.startsWith(wanted.replace(/\/+$/, ""))) {
            break;
          }
          endpointModelsUrlRef.current = msg.base_url;
          setEndpointModels({
            baseUrl: msg.base_url,
            models: msg.models || [],
            loading: false,
            cached: Boolean(msg.cached),
            error: msg.error || null,
          });
          break;
        }
        case "bot_created": {
          const bot = msg.bot;
          const mainSess = msg.main_session;
          setBots((prev) => insertIfAbsent(prev, bot));
          const pendingKey = pendingBotKeyRef.current;
          if (pendingKey && pendingKey.name === bot.name) {
            pendingBotKeyRef.current = null;
            sendFrame({ type: "set_bot_api_key", bot_id: bot.id, api_key: pendingKey.key });
          }
          if (mainSess) {
            setSessionsByBot((prev) => applyBotMainSession(prev, bot.id, mainSess));
            if (!activeSessionRef.current && !activeRoomRef.current && !activeRemoteRef.current) {
              // Pick the new bot's thread as the chat target, but don't pull the user out
              // of a workspace view they deep-linked to (e.g. /memory).
              selectSession(bot.id, mainSess.id, {
                auto: true,
                keepView: activeViewRef.current !== "chat",
              });
            }
          }
          showToast(`Created bot ${bot.name}`, true);
          break;
        }
        case "bot_updated": {
          const bot = msg.bot;
          setBots((prev) => replaceById(prev, bot));
          setEditingBot((cur) => (cur && cur.id === bot.id ? bot : cur));
          if (msg.persona_sync) {
            const t = personaSyncToast(bot.name, msg.persona_sync);
            showToast(
              t.text,
              t.ok,
              t.offerOverwrite
                ? {
                    label: "Overwrite",
                    onAction: () =>
                      sendFrame({
                        type: "update_bot",
                        bot_id: bot.id,
                        spec: { force_persona: true },
                      }),
                  }
                : undefined
            );
          }
          break;
        }
        case "bot_deleted": {
          const id = String(msg.bot_id);
          setBots((prev) => removeById(prev, id));
          setSessionsByBot((prev) => omitKey(prev, id));
          setEditingBot((cur) => (cur && cur.id === id ? null : cur));
          setBotSandboxes((prev) => omitKey(prev, id));
          if (activeBotRef.current === id) {
            lastEventSeqRef.current = 0;
            setActiveBotId(null);
            setActiveSessionId(null);
            setTimelineItems([]);
            setLiveText("");
            setLiveThinking("");
            setIsStreaming(false);
          }
          break;
        }
        case "sessions": {
          const bid = String(msg.bot_id);
          const list = sortSessions(msg.sessions || []);
          setSessionsByBot((prev) => ({ ...prev, [bid]: list }));
          sessionsLoadedRef.current.add(bid);
          if (routeApiRef.current.resolvePendingRoute(bid, list)) break;
          if (!activeSessionRef.current && !activeRoomRef.current && !activeRemoteRef.current) {
            const firstBot = botsRef.current[0];
            if ((!firstBot || firstBot.id === bid) && list.length > 0) {
              const main = mainSessionOf(list);
              if (main) {
                selectSession(bid, main.id, {
                  auto: true,
                  keepView: activeViewRef.current !== "chat",
                });
              }
            }
          }
          break;
        }
        case "session_updated": {
          const s = msg.session;
          if (pendingForkParentRef.current && s.parent_id === pendingForkParentRef.current) {
            pendingForkParentRef.current = null;
            setSessionsByBot((prev) => applySessionUpdated(prev, s, activeSessionRef.current).sessionsByBot);
            selectSession(s.bot_id, s.id);
            showToast(`Opened fork "${s.title}"`, true);
            break;
          }
          let fallbackMainId: string | null = null;
          setSessionsByBot((prev) => {
            const change = applySessionUpdated(prev, s, activeSessionRef.current);
            fallbackMainId = change.fallbackMainId;
            return change.sessionsByBot;
          });
          if (fallbackMainId) {
            selectSession(s.bot_id, fallbackMainId, { auto: true });
          }
          break;
        }
        case "session_deleted": {
          const bid = String(msg.bot_id);
          const sid = String(msg.session_id);
          let fallbackMainId: string | null = null;
          setSessionsByBot((prev) => {
            const change = applySessionDeleted(prev, bid, sid, activeSessionRef.current);
            fallbackMainId = change.fallbackMainId;
            return change.sessionsByBot;
          });
          if (activeSessionRef.current === sid) {
            if (fallbackMainId) {
              selectSession(bid, fallbackMainId, { auto: true });
            } else {
              setActiveSessionId(null);
              activeSessionRef.current = null;
              setTimelineItems([]);
            }
          }
          break;
        }
        case "replay": {
          const sid = String(msg.session_id);
          if (sid !== activeSessionRef.current) break;
          const evs = msg.events || [];
          const perms = msg.pending_permissions || [];
          // A reset window skipped events after `after_seq`: replace, never append.
          const isIncremental =
            incrementalReplaySessionRef.current === sid && !msg.window?.reset;
          incrementalReplaySessionRef.current = null;
          foldReplayTasks(sid, evs);
          const contextInit = (msg.window?.context ?? [])
            .map((e) => e.payload)
            .find((p) => p.kind === "session_init");
          if (contextInit?.kind === "session_init") {
            if (contextInit.model) setSessionModel(contextInit.model);
            if (contextInit.slash_commands?.length) setSlashCommands(contextInit.slash_commands);
          }

          if (isIncremental) {
            loadedEventsRef.current = mergeEvents(loadedEventsRef.current, evs);
            const built = buildTimelineFromReplay(evs, []);
            if (built.maxSeq > lastEventSeqRef.current) {
              lastEventSeqRef.current = built.maxSeq;
            }
            if (evs.length > 0) {
              setTimelineItems((prev) => buildTimelineFromReplay(evs, prev).items);
            }
            setPendingPermissions(perms);
            if (built.sessionModel) setSessionModel(built.sessionModel);
            if (built.slashCommands.length) setSlashCommands(built.slashCommands);
            if (built.rateLimit) setRateLimit(built.rateLimit);
          } else {
            loadedEventsRef.current = evs;
            heldLiveEventsRef.current = [];
            setHistoryWindow(windowFromReplay(sid, evs, msg.window));
            const built = buildTimelineFromReplay(evs);
            lastEventSeqRef.current = built.maxSeq;
            setTimelineItems(built.items);
            setLiveText("");
            setLiveThinking("");
            setIsStreaming(false);
            setPendingPermissions(perms);
            setWithdrawnPermissions([]);
            if (built.sessionModel) setSessionModel(built.sessionModel);
            if (built.slashCommands.length) setSlashCommands(built.slashCommands);
            if (built.rateLimit) setRateLimit(built.rateLimit);
          }
          break;
        }
        case "older_events":
        case "remote_older_events": {
          const sid = String(msg.session_id);
          const win = historyWindowRef.current;
          const viewed =
            msg.type === "older_events"
              ? activeSessionRef.current
              : activeRemoteRef.current?.hostName === msg.host_name
                ? activeRemoteRef.current.sessionId
                : null;
          if (sid !== viewed || !win || win.sessionId !== sid) break;
          const evs = msg.events || [];
          if (evs.length) {
            loadedEventsRef.current = mergeEvents(evs, loadedEventsRef.current);
            setTimelineItems(buildTimelineFromReplay(loadedEventsRef.current).items);
          }
          setHistoryWindow((cur) =>
            cur && cur.sessionId === sid
              ? applyOlderPage(cur, msg.before_seq, evs, msg.has_older)
              : cur
          );
          break;
        }
        case "newer_events": {
          const sid = String(msg.session_id);
          const win = historyWindowRef.current;
          if (sid !== activeSessionRef.current || !win || win.sessionId !== sid) break;
          const next = applyNewerPage(win, msg.after_seq, msg.events || [], msg.has_newer);
          if (!next) {
            setHistoryWindow((cur) => (cur ? { ...cur, loadingNewer: false } : cur));
            break;
          }
          let loaded = mergeEvents(loadedEventsRef.current, msg.events || []);
          if (!next.hasNewer) {
            // At the live tail: the live events held back meanwhile follow.
            loaded = mergeEvents(loaded, heldLiveEventsRef.current);
            heldLiveEventsRef.current = [];
          }
          loadedEventsRef.current = loaded;
          setTimelineItems(buildTimelineFromReplay(loaded).items);
          setHistoryWindow(next);
          break;
        }
        case "events_around": {
          const sid = String(msg.session_id);
          const win = historyWindowRef.current;
          if (sid !== activeSessionRef.current || !win || win.sessionId !== sid) break;
          const contextInit = (msg.context ?? [])
            .map((e) => e.payload)
            .find((p) => p.kind === "session_init");
          if (contextInit?.kind === "session_init") {
            if (contextInit.model) setSessionModel(contextInit.model);
            if (contextInit.slash_commands?.length) setSlashCommands(contextInit.slash_commands);
          }
          let loaded = msg.events || [];
          if (!msg.has_newer) {
            loaded = mergeEvents(loaded, heldLiveEventsRef.current);
            heldLiveEventsRef.current = [];
          }
          loadedEventsRef.current = loaded;
          setTimelineItems(buildTimelineFromReplay(loaded).items);
          setLiveText("");
          setLiveThinking("");
          setIsStreaming(false);
          setHistoryWindow(
            windowFromAround(sid, msg.events || [], msg.start_seq, msg.has_older, msg.has_newer)
          );
          break;
        }
        case "event": {
          const ev = msg.event;
          if (
            ev.payload.kind === "user_message" &&
            pendingSteersRef.current.delete(ev.payload.delivery_id)
          ) {
            showToast(steerOutcomeToast(ev.payload.steered === true), true);
          }
          if (ev.session_id !== activeSessionRef.current) break;
          if (ev.seq > lastEventSeqRef.current) {
            lastEventSeqRef.current = ev.seq;
          }
          if (historyWindowRef.current?.hasNewer) {
            // A window around an older message is shown: hold the event back until newer
            // pages reach the live tail.
            if (ev.seq > 0) heldLiveEventsRef.current.push(ev);
            applyLiveEvent(ev, false);
          } else {
            if (ev.seq > 0) {
              const loaded = loadedEventsRef.current;
              if (!loaded.length || ev.seq > loaded[loaded.length - 1].seq) loaded.push(ev);
              else loadedEventsRef.current = mergeEvents(loaded, [ev]);
            }
            applyLiveEvent(ev);
          }
          if (ev.payload.kind === "turn_complete") {
            sendFrame({ type: "get_quota_stats" }, { silent: true });
          }
          break;
        }
        case "search_results": {
          setSearchQuery(String(msg.query || ""));
          setSearchHits(msg.hits || []);
          setSearchLoading(false);
          break;
        }
        case "rooms": {
          const list = msg.rooms || [];
          setRooms(list);
          const pending = pendingRouteRef.current;
          if (pending?.kind === "room" && list.some((r) => r.id === pending.room)) {
            pendingRouteRef.current = null;
            replaceNextNavRef.current = true;
            routeApiRef.current.selectRoom(pending.room);
          }
          break;
        }
        case "room_updated": {
          const r = msg.room;
          setRooms((prev) => upsertById(prev, r, "append"));
          break;
        }
        case "room_deleted": {
          const rid = String(msg.room_id);
          setRooms((prev) => removeById(prev, rid));
          if (activeRoomRef.current === rid) setActiveRoomId(null);
          break;
        }
        case "room_messages": {
          const rid = String(msg.room_id);
          setRoomMessages((prev) => ({ ...prev, [rid]: msg.messages || [] }));
          break;
        }
        case "room_message_added": {
          const m = msg.message;
          setRoomMessages((prev) => ({
            ...prev,
            [m.room_id]: [...(prev[m.room_id] || []), m],
          }));
          break;
        }
        case "hosts": {
          const nextHosts = msg.hosts || [];
          setHosts(nextHosts);
          // The daemon reports each host's configured token variable: the auth dialog
          // shows it after a reload (saving it unchanged no longer clears it).
          setHostAuthByHost((prev) => {
            const next = { ...prev };
            for (const h of nextHosts) next[h.id] = h.auth_token_env ?? null;
            return next;
          });
          // Apply any pending auth_token_env attached during Add Host
          const pending = pendingHostAuthRef.current;
          for (const h of nextHosts) {
            const key = `${h.name}|${h.ws_url}`;
            if (pending[key]) {
              const envVar = pending[key];
              delete pending[key];
              sendFrame(
                { type: "set_host_auth", host_id: h.id, auth_token_env: envVar },
                { silent: true }
              );
              setHostAuthByHost((prev) => ({ ...prev, [h.id]: envVar }));
            }
          }
          sendFrame({ type: "list_remote_bots" }, { silent: true });
          break;
        }
        case "remote_bots":
          setRemoteHosts(msg.hosts || []);
          break;
        case "remote_sessions": {
          const hName = String(msg.host_name || "");
          const bid = String(msg.bot_id || "");
          const sessions = msg.sessions || [];
          const key = `${hName}:${bid}`;
          setRemoteSessionsByBot((prev) => ({ ...prev, [key]: sessions }));

          const rem = activeRemoteRef.current;
          if (rem && rem.hostName === hName && rem.botId === bid && sessions.length > 0) {
            if (!rem.sessionId) {
              const main = sessions.find((s) => s.kind === "main") || sessions[0];
              lastRemoteEventSeqRef.current = 0;
              incrementalRemoteSessionRef.current = null;
              setActiveRemote({
                ...rem,
                sessionId: main.id,
                sessionTitle: main.title || (main.kind === "main" ? "Main" : "Thread"),
                status: main.status,
              });
              sendFrame(
                {
                  type: "remote_subscribe",
                  host_name: rem.hostName,
                  session_id: main.id,
                  after_seq: 0,
                  tail: HISTORY_TAIL,
                },
                { silent: true }
              );
            } else {
              const matched = sessions.find((s) => s.id === rem.sessionId);
              if (matched) {
                setActiveRemote({
                  ...rem,
                  sessionTitle: matched.title || (matched.kind === "main" ? "Main" : "Thread"),
                  status: matched.status,
                });
              }
            }
          }
          break;
        }
        case "remote_replay": {
          const rem = activeRemoteRef.current;
          const sid = String(msg.session_id || "");
          if (!rem || rem.sessionId !== sid) break;
          const evs = msg.events || [];
          const perms = msg.pending_permissions || [];
          const isIncremental =
            incrementalRemoteSessionRef.current === sid && !msg.window?.reset;
          incrementalRemoteSessionRef.current = null;
          foldReplayTasks(sid, evs);

          if (isIncremental) {
            loadedEventsRef.current = mergeEvents(loadedEventsRef.current, evs);
            const built = buildTimelineFromReplay(evs, []);
            if (built.maxSeq > lastRemoteEventSeqRef.current) {
              lastRemoteEventSeqRef.current = built.maxSeq;
            }
            if (evs.length > 0) {
              setTimelineItems((prev) => buildTimelineFromReplay(evs, prev).items);
            }
            setPendingPermissions(perms);
          } else {
            loadedEventsRef.current = evs;
            // The peer pages its history when it answered `tail` with a window.
            setHistoryWindow(windowFromReplay(sid, evs, msg.window, rem.hostName));
            const built = buildTimelineFromReplay(evs);
            lastRemoteEventSeqRef.current = built.maxSeq;
            setTimelineItems(built.items);
            setLiveText("");
            setLiveThinking("");
            setIsStreaming(false);
            setPendingPermissions(perms);
            setWithdrawnPermissions([]);
          }
          break;
        }
        case "remote_event": {
          const rem = activeRemoteRef.current;
          const ev = msg.event;
          if (!rem || rem.sessionId !== ev.session_id) break;
          if (ev.seq > lastRemoteEventSeqRef.current) {
            lastRemoteEventSeqRef.current = ev.seq;
          }
          if (ev.seq > 0) loadedEventsRef.current = mergeEvents(loadedEventsRef.current, [ev]);
          applyLiveEvent(ev);
          break;
        }
        case "goal_updated": {
          const sid = String(msg.session_id);
          const goal = msg.goal;
          setGoalsBySession((prev) => setOrOmitKey(prev, sid, goal));
          break;
        }
        case "loop_updated": {
          const sid = String(msg.session_id);
          const lp = msg.session_loop;
          setLoopsBySession((prev) => setOrOmitKey(prev, sid, lp));
          break;
        }
        case "kanban_board": {
          const tasks = msg.tasks || [];
          setKanbanTasks(tasks);
          setKanbanOpenCount(countOpenKanbanTasks(tasks));
          break;
        }
        case "kanban_task_detail": {
          setSelectedKanbanTask({
            task: msg.task,
            comments: msg.comments || [],
          });
          break;
        }
        case "kanban_task_updated": {
          const task = msg.task;
          const nextList = applyKanbanTaskUpdated(kanbanTasksRef.current, task);
          kanbanTasksRef.current = nextList;
          setKanbanTasks(nextList);
          setKanbanOpenCount(countOpenKanbanTasks(nextList));
          setSelectedKanbanTask((prev) => syncSelectedKanbanTask(prev, task));
          break;
        }
        case "kanban_task_deleted": {
          const id = String(msg.task_id);
          const nextList = applyKanbanTaskDeleted(kanbanTasksRef.current, id);
          kanbanTasksRef.current = nextList;
          setKanbanTasks(nextList);
          setKanbanOpenCount(countOpenKanbanTasks(nextList));
          setSelectedKanbanTask((prev) => dropSelectedKanbanTask(prev, id));
          setKanbanContracts((prev) => omitKey(prev, id));
          break;
        }
        case "memory_list":
          setMemoryFacts(msg.facts || []);
          markLoaded("memory");
          if (msg.stats) setMemoryStats(msg.stats);
          break;
        case "memory_recalled":
          setMemoryRecalled(msg.hits || []);
          break;
        case "memory_updated": {
          const fact = msg.fact;
          setMemoryFacts((prev) => upsertById(prev, fact));
          if (!fact.valid_until) {
            showToast(`Memory saved: ${fact.subject} ${fact.predicate}`, true);
          }
          break;
        }
        case "memory_exported": {
          const exp = msg.export;
          const mime =
            exp.format === "json" ? "application/json" : "text/markdown;charset=utf-8";
          const blob = new Blob([exp.content], { type: mime });
          const url = URL.createObjectURL(blob);
          const a = document.createElement("a");
          a.href = url;
          a.download = exp.filename;
          document.body.appendChild(a);
          a.click();
          document.body.removeChild(a);
          URL.revokeObjectURL(url);
          showToast(`Exported ${exp.fact_count} memory facts to ${exp.filename}`, true);
          break;
        }
        case "memory_forgotten": {
          const gone = new Set(msg.fact_ids);
          setMemoryFacts((prev) => prev.filter((f) => !gone.has(f.id)));
          setMemoryRecalled((prev) => (prev ? prev.filter((h) => !gone.has(h.fact.id)) : prev));
          setMemoryHistory((prev) =>
            prev ? { ...prev, facts: prev.facts.filter((f) => !gone.has(f.id)) } : prev
          );
          setMemoryReview((prev) =>
            prev
              ? {
                  ...prev,
                  items: prev.items.filter(
                    (i) => !gone.has(i.fact.id) && !(i.related && gone.has(i.related.id))
                  ),
                }
              : prev
          );
          showToast(`Permanently deleted ${gone.size} memory fact(s) incl. history`, true);
          break;
        }
        case "memory_review":
          setMemoryReview(msg.report);
          break;
        case "memory_compacted": {
          const rep = msg.report;
          showToast(`Memory access log compacted: ${rep.rows_removed} rows folded`, true);
          break;
        }
        case "memory_history_result":
          setMemoryHistory({
            subject: String(msg.subject || ""),
            facts: msg.facts || [],
          });
          break;
        case "jobs":
          setJobs(msg.jobs || []);
          markLoaded("jobs");
          break;
        case "job_updated": {
          const j = msg.job;
          setJobs((prev) => upsertById(prev, j));
          const waiter = pendingJobSubmitsRef.current.find((p) => p.match(j));
          if (waiter) {
            window.clearTimeout(waiter.timer);
            pendingJobSubmitsRef.current = pendingJobSubmitsRef.current.filter(
              (p) => p !== waiter
            );
            waiter.resolve(j);
          }
          break;
        }
        case "job_deleted": {
          const jid = String(msg.job_id);
          setJobs((prev) => removeById(prev, jid));
          setJobRuns((prev) => prev.filter((r) => r.job_id !== jid));
          setJobScratches((prev) => omitKey(prev, jid));
          break;
        }
        case "job_runs": {
          const frame = msg;
          const runs = Array.isArray(frame.runs) ? frame.runs : [];
          const targetJobId = frame.job_id ?? null;
          setJobRuns((prev) => mergeJobRuns(prev, runs, targetJobId));
          break;
        }
        case "job_run_updated": {
          const frame = msg;
          const run = frame.run;
          if (!run) break;
          setJobRuns((prev) => upsertJobRun(prev, run));
          if (run.session_id) {
            sendFrame({ type: "list_sessions", bot_id: run.bot_id }, { silent: true });
          }
          if (run.outcome !== "running") {
            const job = jobsRef.current.find((j) => j.id === run.job_id);
            const routineName = job?.name || "Routine";
            const outcomeLabels: Record<JobRunOutcome, string> = {
              running: "running",
              succeeded: "ok",
              nothing_to_do: "nothing to do",
              skipped_pre_check: "skipped (pre-check)",
              skipped_quota: "skipped (quota)",
              skipped_active_hours: "skipped (active hours)",
              skipped_idle_guard: "skipped (idle guard)",
              failed: "failed",
            };
            const label = outcomeLabels[run.outcome] || run.outcome;
            const summary = run.summary ? ` · ${run.summary.slice(0, 72)}` : "";
            const sid = run.session_id;
            showToast(
              `${routineName}: ${label}${summary}`,
              run.outcome !== "failed",
              sid
                ? {
                    label: "Open",
                    onAction: () => selectSession(run.bot_id, sid),
                  }
                : undefined
            );
          }
          break;
        }
        case "hooks_list":
          setHooks(msg.hooks || []);
          markLoaded("hooks");
          break;
        case "config_issues":
          setConfigIssues(Array.isArray(msg.issues) ? (msg.issues) : []);
          break;
        case "hook_tested": {
          const id = String(msg.id);
          setHookTestResults((prev) => ({
            ...prev,
            [id]: { ok: Boolean(msg.ok), detail: String(msg.detail || "") },
          }));
          showToast(
            msg.ok
              ? `Hook test passed: ${String(msg.detail || "")}`
              : `Hook test failed: ${String(msg.detail || "")}`,
            Boolean(msg.ok)
          );
          break;
        }
        case "library":
          setLibraryItems(msg.items || []);
          markLoaded("library");
          break;
        case "bot_library": {
          const bid = String(msg.bot_id);
          setBotLibraryMap((prev) => ({ ...prev, [bid]: msg.item_ids || [] }));
          break;
        }
        case "knowledge_list": {
          const docs = msg.docs || [];
          setKnowledgeDocs(docs);
          markLoaded("knowledge");
          const op = pendingKnowledgeRef.current;
          if (op && knowledgeOpDone(op, docs)) {
            pendingKnowledgeRef.current = null;
            showToast(op.kind === "save" ? `Saved ${op.slug}` : `Deleted ${op.slug}`, true);
          }
          break;
        }
        case "knowledge_document": {
          const doc = msg.doc as KnowledgeDoc | undefined;
          if (doc) setKnowledgeDocs((prev) => upsertKnowledgeDoc(prev, doc));
          break;
        }
        case "knowledge_search_results":
          setKnowledgeHits(msg.hits || []);
          break;
        case "audit_log":
          setAuditEntries(msg.entries || []);
          markLoaded("audit");
          break;
        case "quota_stats":
          setQuotaStats(msg.stats || null);
          break;
        case "postfach":
          setPostfach(msg.items || []);
          break;
        case "postfach_added": {
          const item = msg.item;
          setPostfach((prev) => moveToFront(prev, item));
          // `push: false` = recorded quietly (e.g. for a later digest): list it, no toast.
          if (msg.push !== false) showToast(`Inbox: ${item.title}`, true);
          break;
        }
        case "proposals":
          setProposals(msg.proposals || []);
          break;
        case "proposal_updated": {
          const p = msg.proposal;
          setProposals((prev) => upsertById(prev, p));
          break;
        }
        case "worktree_action_result":
          setWorktreeResult({
            title: `Worktree · ${String(msg.action || "result")}`,
            output: String(msg.output || "(no output)"),
            action: msg.action,
          });
          break;
        case "worktree_diff_files": {
          const sid = String(msg.session_id || "");
          setDiffReview((prev) =>
            prev && prev.sessionId === sid
              ? {
                  ...prev,
                  loading: false,
                  branch: String(msg.branch || ""),
                  baseBranch: String(msg.base_branch || "main"),
                  files: msg.files || [],
                  prUrl: msg.pr_url ? String(msg.pr_url) : null,
                }
              : prev
          );
          break;
        }
        case "review_draft": {
          const sid = String(msg.session_id || "");
          // A save still waiting for its debounce wins over older copies coming back.
          if (pendingDraftRef.current?.sessionId === sid) break;
          setDiffReview((prev) =>
            prev && prev.sessionId === sid ? { ...prev, draft: msg.draft ?? EMPTY_REVIEW_DRAFT } : prev
          );
          break;
        }
        case "worktree_pr_opened": {
          const prUrl = String(msg.pr_url || "");
          const sid = String(msg.session_id || "");
          setDiffReview((prev) =>
            prev && prev.sessionId === sid ? { ...prev, prUrl, prBusy: false } : prev
          );
          showToast(`PR opened: ${prUrl}`, true);
          break;
        }
        case "epic_planned": {
          const sess = msg.session;
          const board = String(msg.board || "default");
          if (sess) {
            setSessionsByBot((prev) => addSessionIfAbsent(prev, sess));
            showToast(`Epic DAG planning started on board "${board}"`, true, {
              label: "Open Thread",
              onAction: () => selectSession(sess.bot_id, sess.id),
            });
          }
          break;
        }
        case "checkpoints": {
          setCheckpoints(msg.checkpoints || []);
          setCheckpointsLoading(false);
          const pending = pendingRewindRef.current;
          if (pending && pending.sid === msg.session_id) {
            pendingRewindRef.current = null;
            const cp = checkpointForMessage(msg.checkpoints || [], pending.seq);
            if (!cp) {
              showToast(
                `No checkpoint after #${pending.seq}: no turn started since, so the files are already at this state`,
                false
              );
            } else {
              // Same confirm step as the Checkpoints dialog: what changes, then Restore.
              setRewindOpen(true);
              previewRewind(cp);
            }
          }
          break;
        }
        case "rewind_result":
          setRewindOpen(false);
          setRewindPreview(null);
          lastRewindUndoRef.current = msg.undo_ref
            ? { sessionId: msg.session_id, ref: msg.undo_ref }
            : null;
          showToast(String(msg.message || "Checkpoint restored"), true, {
            label: "Undo restore",
            onAction: () => undoRewind(),
          });
          break;
        case "rewind_preview":
          setRewindPreview((prev) =>
            prev && prev.checkpointId === msg.checkpoint_id
              ? { ...prev, loading: false, workspace: msg.workspace, files: msg.files || [] }
              : prev
          );
          break;
        case "rewind_undone":
          lastRewindUndoRef.current = null;
          showToast(String(msg.message || "Restore undone"), true);
          break;
        case "btw_reply":
          setBtwState({
            question: String(msg.question || ""),
            answer: String(msg.answer || ""),
            loading: false,
            error: msg.error ? String(msg.error) : null,
          });
          break;
        case "background_started": {
          const sess = msg.session;
          setSessionsByBot((prev) => addSessionIfAbsent(prev, sess));
          showToast(`Background thread started: ${sess.title}`, true, {
            label: "Open",
            onAction: () => selectSession(sess.bot_id, sess.id),
          });
          break;
        }
        case "channel_sent": {
          const report = msg.report as ChannelSendReport;
          showToast(channelSendSummary(report), !report.error);
          break;
        }
        case "handoff_result":
          showToast(
            `${String(msg.target || "bridge")}: ${String(msg.detail || (msg.ok ? "sent" : "failed"))}`,
            Boolean(msg.ok)
          );
          break;
        case "session_exported": {
          const filename = String(msg.filename || "session.md");
          const content = String(msg.content || "");
          const blob = new Blob([content], { type: "text/plain;charset=utf-8" });
          const url = URL.createObjectURL(blob);
          const a = document.createElement("a");
          a.href = url;
          a.download = filename;
          document.body.appendChild(a);
          a.click();
          document.body.removeChild(a);
          URL.revokeObjectURL(url);
          const red = Number(msg.redacted_count || 0);
          showToast(
            red > 0 ? `Exported ${filename} (${red} secrets redacted)` : `Exported ${filename}`,
            true
          );
          break;
        }
        case "context_ref_completions":
          setContextRefItems(msg.items || []);
          break;
        case "playbooks_list": {
          const list = msg.playbooks || [];
          setPlaybooks(list);
          if (msg.capabilities) {
            setPlaybookCapabilities(msg.capabilities);
          }
          const cur = activePlaybookRef.current;
          const next = cur && list.some((p) => p.slug === cur) ? cur : list[0]?.slug || null;
          setActivePlaybook(next);
          if (next) {
            sendFrame({ type: "get_playbook", name: next }, { silent: true });
          } else {
            setPlaybookDetail(null);
          }
          break;
        }
        case "playbook_detail": {
          const detail: PlaybookDetailData = {
            summary: msg.summary,
            handbook_md: String(msg.handbook_md || ""),
            guides: msg.guides || [],
            observations: msg.observations || [],
            queue_lines: msg.queue_lines || [],
          };
          setActivePlaybook(detail.summary.slug);
          setPlaybookDetail(detail);
          setPlaybooks((prev) => {
            const exists = prev.some((p) => p.slug === detail.summary.slug);
            return exists
              ? prev.map((p) => (p.slug === detail.summary.slug ? detail.summary : p))
              : [...prev, detail.summary].sort((a, b) => a.slug.localeCompare(b.slug));
          });
          break;
        }
        case "playbook_doc":
          setPlaybookDoc({
            playbook: String(msg.playbook || ""),
            rel_path: String(msg.rel_path || ""),
            content: String(msg.content || ""),
          });
          break;
        case "playbook_search_results":
          setPlaybookSearchHits(msg.hits || []);
          break;
        case "playbook_ingest_progress": {
          const prog = msg.progress;
          if (prog) {
            setPlaybookProgress(prog);
            if (prog.stage === "done") {
              showToast(`Playbook ${prog.playbook}: ${prog.message}`, true);
            } else if (prog.stage === "error") {
              showToast(`Playbook ${prog.playbook}: ${prog.message}`, false);
            }
          }
          break;
        }
        case "playbook_consult_result":
          setPlaybookConsultLoading(false);
          setPlaybookConsult({
            playbook: String(msg.playbook || ""),
            question: String(msg.question || ""),
            answer: String(msg.answer || ""),
            citations: msg.citations || [],
          });
          break;
        case "bot_sandboxes": {
          const frame = msg;
          const map: Record<string, BotSandboxConfig> = {};
          for (const sb of frame.sandboxes || []) {
            map[sb.bot_id] = sb;
          }
          setBotSandboxes(map);
          break;
        }
        case "host_auth_updated": {
          const frame = msg;
          const hid = String(frame.host_id);
          const envVal = frame.auth_token_env ? String(frame.auth_token_env) : null;
          setHostAuthByHost((prev) => ({ ...prev, [hid]: envVal }));
          showToast(
            envVal ? `Host auth env → ${envVal}` : "Host auth env cleared",
            true
          );
          break;
        }
        case "channel_statuses": {
          const frame = msg;
          setChannelStatuses(normalizeChannelStatuses(frame.channels));
          break;
        }
        case "identity_links": {
          const frame = msg;
          setIdentityGroups(Array.isArray(frame.groups) ? frame.groups : []);
          break;
        }
        case "pairing_codes": {
          const frame = msg;
          setPairingCodes(Array.isArray(frame.codes) ? frame.codes : []);
          break;
        }
        case "pairing_resolved": {
          const frame = msg;
          const code = String(frame.code || "");
          const approved = Boolean(frame.approved);
          const channel = frame.channel || "telegram";
          setPairingCodes((prev) => prev.filter((c) => c.code !== code));
          const persistError = frame.persist_error ? String(frame.persist_error) : "";
          const saved = !approved
            ? ""
            : persistError
              ? ` · not saved to config.toml: ${persistError}`
              : frame.persisted
                ? " · saved to config.toml"
                : "";
          showToast(
            `Pairing ${code} ${approved ? "approved" : "rejected"} (${channel})${saved}`,
            approved && !persistError
          );
          break;
        }
        case "catalog": {
          const frame = msg;
          setCatalogEntries(frame.entries || []);
          setGalleryEntries(frame.gallery || []);
          break;
        }
        case "library_meta": {
          const frame = msg;
          const map: Record<string, LibraryItemMeta> = {};
          for (const item of frame.items || []) {
            map[item.item_id] = item;
          }
          setLibraryMeta(map);
          break;
        }
        case "job_scratch": {
          const frame = msg;
          const jid = String(frame.job_id);
          setJobScratches((prev) => ({ ...prev, [jid]: String(frame.scratch ?? "") }));
          setJobScratchLoading((prev) => ({ ...prev, [jid]: false }));
          break;
        }
        case "kanban_board_settings": {
          const frame = msg;
          const settings = frame.settings;
          if (settings && typeof settings.board === "string") {
            setKanbanBoardSettings((prev) => ({ ...prev, [settings.board]: settings }));
          }
          break;
        }
        case "kanban_plans": {
          const frame = msg;
          const map: Record<string, KanbanPlan> = {};
          for (const plan of Array.isArray(frame.plans) ? frame.plans : []) {
            if (plan && typeof plan.board === "string") map[plan.board] = plan;
          }
          setKanbanPlans(map);
          break;
        }
        case "epic_report": {
          const frame = msg;
          if (frame.report) setEpicReport(frame.report);
          setEpicReportLoading(false);
          break;
        }
        case "kanban_contracts": {
          setKanbanContracts(parseKanbanContracts(msg.contracts));
          break;
        }
        case "evolution_snapshot": {
          const frame = msg;
          setEvolutionEpisodes(Array.isArray(frame.episodes) ? frame.episodes : []);
          const cands = Array.isArray(frame.candidates) ? frame.candidates : [];
          evolutionCandidatesRef.current = cands;
          setEvolutionCandidates(cands);
          setEvolutionCampaigns(Array.isArray(frame.campaigns) ? frame.campaigns : []);
          const vars = Array.isArray(frame.variants) ? frame.variants : [];
          evolutionVariantsRef.current = vars;
          setEvolutionVariants(vars);
          if (frame.summary) {
            setEvolutionSummary(frame.summary);
          }
          break;
        }
        case "evolution_candidate_updated": {
          const frame = msg;
          const cand = frame.candidate;
          if (!cand) break;
          const prevList = evolutionCandidatesRef.current;
          const existed = prevList.some((c) => c.id === cand.id);
          const nextList = upsertById(prevList, cand);
          evolutionCandidatesRef.current = nextList;
          setEvolutionCandidates(nextList);

          const openAction = !evolutionOpenRef.current
            ? { label: "Inspect", onAction: () => setEvolutionOpen(true) }
            : undefined;
          if (!existed) {
            showToast(`New evolution candidate: ${cand.title}`, true, openAction);
          } else if (cand.status === "active") {
            showToast(`Promoted ${cand.artifact_kind}: ${cand.title}`, true);
          } else if (cand.status === "retired") {
            showToast(`Rolled back: ${cand.title}`, true);
          } else if (cand.status === "rejected") {
            showToast(`Rejected candidate: ${cand.title}`, true);
          } else if (cand.pareto_status === "regressed") {
            showToast(`Evolution regression detected: ${cand.title}`, false, openAction);
          }
          break;
        }
        case "evolution_variant_updated": {
          const frame = msg;
          const variant = frame.variant;
          if (!variant) break;
          const prevList = evolutionVariantsRef.current;
          const nextList = upsertById(prevList, variant);
          evolutionVariantsRef.current = nextList;
          setEvolutionVariants(nextList);

          const openAction = !evolutionOpenRef.current
            ? { label: "Open Archive", onAction: () => setEvolutionOpen(true) }
            : undefined;
          if (variant.status === "rejected_reward_hack") {
            showToast(
              `Variant gen ${variant.generation} rejected: reward-hack guard triggered`,
              false,
              openAction
            );
          } else if (variant.pareto_frontier && variant.eval_passed) {
            showToast(
              `New Pareto frontier variant (gen ${variant.generation} · score ${variant.score.toFixed(2)} · CMP ${variant.cmp_score.toFixed(2)})`,
              true,
              openAction
            );
          } else if (variant.status === "passed") {
            showToast(
              `Archive variant gen ${variant.generation} passed (score ${variant.score.toFixed(2)})`,
              true
            );
          } else if (variant.status === "failed") {
            showToast(`Archive variant gen ${variant.generation} failed evaluation`, false);
          } else if (variant.status === "discarded") {
            showToast(`Discarded archive variant gen ${variant.generation}`, true);
          }
          break;
        }
        case "evolution_summary_updated": {
          const frame = msg;
          if (frame.summary) {
            setEvolutionSummary(frame.summary);
          }
          break;
        }
        case "update_status": {
          handleUpdateFrame(msg);
          break;
        }
        case "pairing_created":
        case "web_sessions":
        case "test_notification_sent": {
          handleRemoteFrame(msg);
          break;
        }
        case "maintenance_status": {
          handleMaintenanceFrame(msg);
          break;
        }
        case "hub_overview":
        case "hub_request_updated":
        case "peer_tokens":
        case "peer_token_created": {
          handleHubFrame(msg);
          break;
        }
        case "needs_you":
        case "needs_you_updated":
        case "needs_you_acted":
        case "mission_control":
        case "park_acted": {
          handleCockpitFrame(msg);
          break;
        }
        case "auto_confirm_settings": {
          const frame = msg;
          if (typeof frame.memory === "boolean") {
            autoConfirmMemoryRef.current = frame.memory;
            setAutoConfirmMemory(frame.memory);
          }
          if (typeof frame.evolution === "boolean") {
            autoConfirmEvolutionRef.current = frame.evolution;
            setAutoConfirmEvolution(frame.evolution);
          }
          break;
        }
        case "error": {
          handleMaintenanceFrame(msg);
          const errMsg = String(msg.message || msg.code || "Daemon error");
          setDiffReview((prev) => (prev ? { ...prev, loading: false, prBusy: false } : prev));
          setCheckpointsLoading(false);
          setRewindPreview((prev) =>
            prev && prev.loading ? { ...prev, loading: false, error: errMsg } : prev
          );
          setJobScratchLoading({});
          setBtwState((prev) =>
            prev && prev.loading ? { ...prev, loading: false, error: errMsg } : prev
          );
          setPlaybookConsultLoading(false);
          setSearchLoading(false);
          onCockpitError();
          setEpicReportLoading(false);
          // A knowledge save or delete that failed: no success toast later.
          pendingKnowledgeRef.current = null;
          // A pending create/update job form shows the error inline instead of a toast.
          const jobWaiter = pendingJobSubmitsRef.current[0];
          if (jobWaiter) {
            window.clearTimeout(jobWaiter.timer);
            pendingJobSubmitsRef.current = pendingJobSubmitsRef.current.slice(1);
            jobWaiter.reject(new Error(errMsg));
            break;
          }
          showToast(errMsg, false);
          break;
        }
        default:
          break;
      }
    };

    const connect = () => {
      if (closed) return;
      const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
      // Authenticated by the `hespa_session` cookie; the URL never carries the token.
      const wsUrl = `${proto}//${window.location.host}/ws`;
      const ws = new WebSocket(wsUrl);
      wsRef.current = ws;

      ws.onopen = () => {
        backoff = 1000;
        setConnected(true);
        ws.send(
          JSON.stringify({
            type: "hello",
            protocol_version: 5,
            client_name: "hespa-web",
            client_version: "0.4.0",
            features: [
              "update_status",
              "interactive_prompts",
              FEATURE_NEEDS_YOU,
              FEATURE_CHANNEL_STATUS,
              FEATURE_HUB,
              FEATURE_PAGED_HISTORY,
            ],
          })
        );
        if (pingTimer) window.clearInterval(pingTimer);
        pingTimer = window.setInterval(() => {
          if (ws.readyState === WebSocket.OPEN) {
            ws.send(JSON.stringify({ type: "ping" }));
          }
        }, 20000);
      };

      ws.onmessage = (e) => {
        try {
          const parsed = JSON.parse(String(e.data));
          handleFrame(parsed);
        } catch {
          // ignore malformed frames
        }
      };

      ws.onclose = () => {
        setConnected(false);
        if (pingTimer) window.clearInterval(pingTimer);
        if (closed) return;
        // A rejected upgrade (401) or a revoked device looks like a plain close: ask the
        // daemon whether this browser is still signed in before reconnecting.
        void fetchAuthStatus().then((status) => {
          if (closed) return;
          if (status && status.auth_required && !status.authenticated) {
            closed = true;
            window.dispatchEvent(new CustomEvent(AUTH_LOST_EVENT));
            return;
          }
          reconnectTimer = window.setTimeout(connect, backoff);
          backoff = Math.min(backoff * 1.6, 8000);
        });
      };

      ws.onerror = () => {
        ws.close();
      };
    };

    connect();
    return () => {
      closed = true;
      if (reconnectTimer) window.clearTimeout(reconnectTimer);
      if (pingTimer) window.clearInterval(pingTimer);
      wsRef.current?.close();
    };
  }, [
    markLoaded,
    refreshView,
    selectSession,
    sendFrame,
    setEvolutionOpen,
    showToast,
    undoRewind,
    previewRewind,
    handleUpdateFrame,
    noteDaemonVersion,
    handleRemoteFrame,
    handleHubFrame,
    handleMaintenanceFrame,
    handleCockpitFrame,
    onCockpitHello,
    onCockpitError,
  ]);

  // Notification clicks on an already open app: the service worker posts the target URL.
  useEffect(() => {
    if (!("serviceWorker" in navigator)) return;
    const onMessage = (e: MessageEvent) => {
      const data = e.data as { type?: string; url?: string } | null;
      if (data?.type !== "hespa:navigate" || typeof data.url !== "string") return;
      let route: Route;
      try {
        const u = new URL(data.url, window.location.origin);
        route = parseRoute(u.pathname, u.search, u.hash);
      } catch {
        return;
      }
      if (route.kind !== "home") applyRoute(route);
    };
    navigator.serviceWorker.addEventListener("message", onMessage);
    return () => navigator.serviceWorker.removeEventListener("message", onMessage);
  }, [applyRoute]);

  // Address bar follows the visible place (pushState for navigation, replaceState for
  // automatic selection, canonicalization and back/forward).
  useEffect(() => {
    if (pendingRouteRef.current) return;
    let route: Route | null = null;
    if (remote.devicesOpen) route = { kind: "overlay", overlay: "settings" };
    else if (channelsOpen) route = { kind: "overlay", overlay: "channels" };
    else if (inboxOpen) route = { kind: "overlay", overlay: "inbox" };
    else if (activeView !== "chat") route = { kind: "view", view: activeView };
    else if (activeRemote) route = null;
    else if (activeRoomId) route = { kind: "room", room: activeRoomId };
    else if (activeSessionId && activeBotId) {
      const bot = botRouteSegment(bots, activeBotId);
      const sess = (sessionsByBot[activeBotId] || []).find((x) => x.id === activeSessionId);
      const seq = urlSeq && urlSeq.sessionId === activeSessionId ? urlSeq.seq : null;
      route =
        sess?.kind === "main" && !seq
          ? { kind: "bot", bot }
          : { kind: "session", bot, session: activeSessionId, seq };
    } else if (connected && bots.length === 0) {
      route = { kind: "home" };
    }
    if (!route) return;
    const path = buildPath(route);
    const loc = window.location;
    const current = loc.pathname + loc.search + loc.hash;
    const replaceFlag = replaceNextNavRef.current;
    replaceNextNavRef.current = false;
    if (path === current) return;
    const currentRoute = parseRoute(loc.pathname, loc.search, loc.hash);
    const isOverlay = route.kind === "overlay";
    if (!isOverlay && currentRoute.kind === "overlay" && overlayBaseRef.current !== null) {
      const base = overlayBaseRef.current;
      overlayBaseRef.current = null;
      const pushedByUs = Boolean(
        (window.history.state as { hespaOverlay?: boolean } | null)?.hespaOverlay
      );
      if (base === path && pushedByUs) {
        window.history.back();
        return;
      }
    }
    const replace =
      replaceFlag ||
      performance.now() - lastPopAtRef.current < 800 ||
      sameTarget(route, currentRoute);
    if (isOverlay && !replace) overlayBaseRef.current = current;
    const state = isOverlay ? { hespaOverlay: true } : null;
    try {
      if (replace) window.history.replaceState(state, "", path);
      else window.history.pushState(state, "", path);
    } catch {
      // History API unavailable (sandboxed frame): routing just doesn't update the URL.
    }
  }, [
    remote.devicesOpen,
    channelsOpen,
    inboxOpen,
    activeView,
    activeRemote,
    activeRoomId,
    activeSessionId,
    activeBotId,
    bots,
    sessionsByBot,
    urlSeq,
    connected,
  ]);

  // Global keyboard layer (lib/shortcuts.ts): ⌘K palette, ⌘/ help, ⌘1–9 bots, ⌘N new
  // thread, ⌘. interrupt (Alt fallbacks for the combinations browsers keep in a tab).
  const shortcutApiRef = useRef({ openThreadModal, interruptActive, selectSession });
  shortcutApiRef.current = { openThreadModal, interruptActive, selectSession };
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      const action = matchShortcut(e, isEditableTarget(e.target));
      if (!action) return;
      // Floating edge panels are dialogs too, but bot and thread shortcuts still apply there.
      const dialogOpen = Boolean(document.querySelector('[role="dialog"]:not([data-edge-panel])'));
      const api = shortcutApiRef.current;
      switch (action.type) {
        case "palette":
          e.preventDefault();
          setPaletteOpen((prev) => !prev);
          return;
        case "help":
          e.preventDefault();
          setShortcutsOpen((prev) => !prev);
          return;
        case "interrupt":
          if (!activeSessionRef.current && !activeRemoteRef.current?.sessionId) return;
          e.preventDefault();
          api.interruptActive();
          return;
        case "panel":
          // Handled by the edge panels (components/shell/EdgePanels.tsx).
          return;
        case "new_thread":
          if (dialogOpen || !activeBotRef.current) return;
          e.preventDefault();
          api.openThreadModal("thread");
          return;
        case "bot": {
          if (dialogOpen) return;
          const bot = botsRef.current[action.index];
          if (!bot) return;
          e.preventDefault();
          const main = mainSessionOf(sessionsByBotRef.current[bot.id] || []);
          if (main) api.selectSession(bot.id, main.id);
          return;
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  // `/settings` deep link: open Devices & notifications once the daemon is connected.
  const settingsAppliedRef = useRef(false);
  useEffect(() => {
    if (!connected || settingsAppliedRef.current) return;
    settingsAppliedRef.current = true;
    if (initialRoute.kind === "overlay" && initialRoute.overlay === "settings") {
      remote.setDevicesOpen(true);
    }
  }, [connected, initialRoute, remote]);

  const clearMemorySearch = useCallback(() => {
    setMemoryRecalled(null);
    setMemoryHistory(null);
  }, []);
  const clearKnowledgeHits = useCallback(() => setKnowledgeHits(null), []);
  const saveKnowledge = useCallback(
    (name: string, content: string, overwrite: boolean) => {
      const slug = knowledgeDocSlug(name);
      if (!slug) {
        showToast(`"${name.trim()}" is not a valid document name`, false);
        return;
      }
      pendingKnowledgeRef.current = { kind: "save", slug, content };
      sendFrame({ type: "save_knowledge", name: name.trim(), content, overwrite });
    },
    [sendFrame, showToast]
  );
  const deleteKnowledge = useCallback(
    (name: string) => {
      const slug = knowledgeDocSlug(name);
      if (!slug) return;
      pendingKnowledgeRef.current = { kind: "delete", slug };
      sendFrame({ type: "delete_knowledge", name: slug });
    },
    [sendFrame]
  );
  const clearPlaybookDoc = useCallback(() => setPlaybookDoc(null), []);
  const clearPlaybookSearch = useCallback(() => setPlaybookSearchHits(null), []);
  const dismissPlaybookProgress = useCallback(() => setPlaybookProgress(null), []);
  const clearPlaybookConsult = useCallback(() => setPlaybookConsult(null), []);

  const streamingValue = useMemo<StreamingState>(
    () => ({ liveText, liveThinking }),
    [liveText, liveThinking]
  );

  const activeTasksKey = activeRoomId
    ? null
    : activeRemote
      ? activeRemote.sessionId
      : activeSessionId;
  const activeTasks = (activeTasksKey && tasksBySession[activeTasksKey]) || EMPTY_TASKS_STATE;
  const tasksValue = useMemo<TasksContextValue>(
    () => ({ tasks: activeTasks, tasksDialogOpen, setTasksDialogOpen }),
    [activeTasks, tasksDialogOpen]
  );

  const value = useMemo<HespaStore>(
    () => ({
      connected,
      hostName,
      daemonVersion,
      engines,
      theme,
      toggleTheme,
      setTheme,
      activeView,
      setActiveView,
      inboxOpen,
      setInboxOpen,
      inboxTab,
      setInboxTab,
      channelsOpen,
      setChannelsOpen,
      channelStatuses,
      navPanelOpen,
      setNavPanelOpen,
      paletteOpen,
      setPaletteOpen,
      onboardingOpen,
      setOnboardingOpen,
      recipesOpen,
      setRecipesOpen,
      libraryCatalogRequested,
      setLibraryCatalogRequested,
      createBotOpen,
      setCreateBotOpen,
      editingBot,
      setEditingBot,
      createThreadModal,
      openThreadModal,
      closeThreadModal,
      createRoomOpen,
      setCreateRoomOpen,
      addHostOpen,
      setAddHostOpen,
      editingHost,
      setEditingHost,
      searchOpen,
      setSearchOpen,
      searchQuery,
      searchHits,
      searchLoading,
      runHistorySearch,
      goalModalOpen,
      setGoalModalOpen,
      loopModalOpen,
      setLoopModalOpen,
      worktreeResult,
      setWorktreeResult,
      diffReview,
      openDiffReview,
      startDiffPr,
      closeDiffReview,
      updateReviewDraft,
      rewindOpen,
      setRewindOpen,
      lightbox,
      setLightbox,
      confirmDialog,
      confirmAction,
      closeConfirmDialog,
      bots,
      sessionsByBot,
      activeBotId,
      activeSessionId,
      activeRoomId,
      activeRemote,
      selectSession,
      jumpToSeq,
      jumpTarget,
      consumeJump,
      historyWindow,
      loadOlderHistory,
      loadNewerHistory,
      loadHistoryAround,
      loadLatestHistory,
      shortcutsOpen,
      setShortcutsOpen,
      configIssues,
      configIssuesOpen,
      setConfigIssuesOpen,
      recheckConfig,
      selectRoom,
      selectRemoteBot,
      deleteBot,
      renameSession,
      pinSession,
      archiveSession,
      deleteSession,
      timelineItems,
      isStreaming,
      pendingPermissions,
      withdrawnPermissions,
      dismissWithdrawnPermission,
      sessionModel,
      rateLimit,
      slashCommands,
      inboxMode,
      setInboxMode,
      btwState,
      setBtwState,
      contextRefItems,
      setContextRefItems,
      rooms,
      roomMessages,
      hosts,
      remoteHosts,
      remoteSessionsByBot,
      loadRemoteSessions,
      removeHost,
      goalsBySession,
      loopsBySession,
      kanbanBoardName,
      switchKanbanBoard,
      kanbanTasks,
      kanbanOpenCount,
      selectedKanbanTask,
      setSelectedKanbanTask,
      kanbanBoardSettings,
      kanbanPlans,
      approveKanbanPlan,
      rejectKanbanPlan,
      epicReport,
      epicReportLoading,
      requestEpicReport,
      kanbanShipDialog,
      openKanbanShipDialog,
      clearKanbanShipDialog,
      loadedLists,
      memoryFacts,
      memoryStats,
      memoryRecalled,
      memoryHistory,
      clearMemorySearch,
      memoryReview,
      setMemoryReview,
      jobs,
      jobRuns,
      hooks,
      hookTestResults,
      libraryItems,
      botLibraryMap,
      catalogEntries,
      galleryEntries,
      refreshCatalog,
      addCatalogRecipe,
      applyGalleryRecipes,
      knowledgeDocs,
      knowledgeHits,
      clearKnowledgeHits,
      saveKnowledge,
      deleteKnowledge,
      playbooks,
      playbookCapabilities,
      activePlaybook,
      selectPlaybook,
      playbookDetail,
      playbookDoc,
      clearPlaybookDoc,
      playbookSearchHits,
      clearPlaybookSearch,
      playbookProgress,
      dismissPlaybookProgress,
      playbookConsult,
      playbookConsultLoading,
      runPlaybookConsult,
      clearPlaybookConsult,
      auditEntries,
      quotaStats,
      postfach,
      proposals,
      checkpoints,
      checkpointsLoading,
      rewindPreview,
      previewRewind,
      cancelRewindPreview,
      confirmRewind,
      undoRewind,
      botSandboxes,
      hostAuthByHost,
      pairingCodes,
      identityGroups,
      identityOpen,
      setIdentityOpen,
      libraryMeta,
      jobScratches,
      jobScratchLoading,
      kanbanContracts,
      evolutionEpisodes,
      evolutionCandidates,
      evolutionCampaigns,
      evolutionVariants,
      evolutionSummary,
      evolutionOpen,
      setEvolutionOpen,
      refreshEvolution,
      autoConfirmMemory,
      autoConfirmEvolution,
      setAutoConfirm,
      toast,
      showToast,
      dismissToast,
      sendFrame,
      sendChatInput,
      interruptActive,
      respondPermission,
      answerQuestion,
      updateActiveBot,
      endpointModels,
      requestEndpointModels,
      createBotWithKey,
      setBotApiKey,
      setBotSandbox,
      setHostAuth,
      addHostWithAuth,
      approvePairingCode,
      linkIdentities,
      unlinkIdentity,
      rejectPairingCode,
      installLibrarySkill,
      curateLibraryItem,
      getJobScratch,
      updateJobScratch,
      listJobRuns,
      runJobNow,
      updateJob,
      submitJob,
      remindDraft,
      openRemind,
      closeRemind,
      sendToChannelDraft,
      openSendToChannel,
      closeSendToChannel,
      sendToChannel,
      setKanbanContract,
      openRewindModal,
      forkFromMessage,
      rewindToMessage,
      refreshView,
      updateStatus: selfUpdate.updateStatus,
      updatesOpen: selfUpdate.updatesOpen,
      setUpdatesOpen: selfUpdate.setUpdatesOpen,
      daemonUpdatedTo: selfUpdate.daemonUpdatedTo,
      daemonDowngraded: selfUpdate.daemonDowngraded,
      checkForUpdate: selfUpdate.checkForUpdate,
      applyUpdate: selfUpdate.applyUpdate,
      setAutoUpdate: selfUpdate.setAutoUpdate,
      ackUpdateNotes: selfUpdate.ackUpdateNotes,
      remote,
      hub,
      maintenance,
      reloadForUpdate: selfUpdate.reloadForUpdate,
    }),
    [
      connected,
      hostName,
      daemonVersion,
      engines,
      theme,
      toggleTheme,
      setTheme,
      activeView,
      setActiveView,
      inboxOpen,
      inboxTab,
      channelsOpen,
      channelStatuses,
      navPanelOpen,
      paletteOpen,
      onboardingOpen,
      recipesOpen,
      libraryCatalogRequested,
      createBotOpen,
      editingBot,
      createThreadModal,
      openThreadModal,
      closeThreadModal,
      createRoomOpen,
      addHostOpen,
      editingHost,
      searchOpen,
      searchQuery,
      searchHits,
      searchLoading,
      runHistorySearch,
      goalModalOpen,
      loopModalOpen,
      worktreeResult,
      diffReview,
      openDiffReview,
      startDiffPr,
      closeDiffReview,
      updateReviewDraft,
      rewindOpen,
      lightbox,
      confirmDialog,
      confirmAction,
      closeConfirmDialog,
      bots,
      sessionsByBot,
      activeBotId,
      activeSessionId,
      activeRoomId,
      activeRemote,
      selectSession,
      jumpToSeq,
      jumpTarget,
      consumeJump,
      historyWindow,
      loadOlderHistory,
      loadNewerHistory,
      loadHistoryAround,
      loadLatestHistory,
      shortcutsOpen,
      setShortcutsOpen,
      configIssues,
      configIssuesOpen,
      setConfigIssuesOpen,
      recheckConfig,
      selectRoom,
      selectRemoteBot,
      deleteBot,
      renameSession,
      pinSession,
      archiveSession,
      deleteSession,
      timelineItems,
      isStreaming,
      pendingPermissions,
      withdrawnPermissions,
      dismissWithdrawnPermission,
      sessionModel,
      rateLimit,
      slashCommands,
      inboxMode,
      btwState,
      contextRefItems,
      rooms,
      roomMessages,
      hosts,
      remoteHosts,
      remoteSessionsByBot,
      loadRemoteSessions,
      removeHost,
      goalsBySession,
      loopsBySession,
      kanbanBoardName,
      switchKanbanBoard,
      kanbanTasks,
      kanbanOpenCount,
      selectedKanbanTask,
      kanbanBoardSettings,
      kanbanPlans,
      approveKanbanPlan,
      rejectKanbanPlan,
      epicReport,
      epicReportLoading,
      requestEpicReport,
      kanbanShipDialog,
      openKanbanShipDialog,
      clearKanbanShipDialog,
      loadedLists,
      memoryFacts,
      memoryStats,
      memoryRecalled,
      memoryHistory,
      clearMemorySearch,
      memoryReview,
      setMemoryReview,
      jobs,
      jobRuns,
      hooks,
      hookTestResults,
      libraryItems,
      botLibraryMap,
      catalogEntries,
      galleryEntries,
      refreshCatalog,
      addCatalogRecipe,
      applyGalleryRecipes,
      knowledgeDocs,
      knowledgeHits,
      clearKnowledgeHits,
      saveKnowledge,
      deleteKnowledge,
      playbooks,
      playbookCapabilities,
      activePlaybook,
      selectPlaybook,
      playbookDetail,
      playbookDoc,
      clearPlaybookDoc,
      playbookSearchHits,
      clearPlaybookSearch,
      playbookProgress,
      dismissPlaybookProgress,
      playbookConsult,
      playbookConsultLoading,
      runPlaybookConsult,
      clearPlaybookConsult,
      auditEntries,
      quotaStats,
      postfach,
      proposals,
      checkpoints,
      checkpointsLoading,
      rewindPreview,
      previewRewind,
      cancelRewindPreview,
      confirmRewind,
      undoRewind,
      botSandboxes,
      hostAuthByHost,
      pairingCodes,
      identityGroups,
      identityOpen,
      setIdentityOpen,
      libraryMeta,
      jobScratches,
      jobScratchLoading,
      kanbanContracts,
      evolutionEpisodes,
      evolutionCandidates,
      evolutionCampaigns,
      evolutionVariants,
      evolutionSummary,
      evolutionOpen,
      setEvolutionOpen,
      refreshEvolution,
      autoConfirmMemory,
      autoConfirmEvolution,
      setAutoConfirm,
      toast,
      showToast,
      dismissToast,
      sendFrame,
      sendChatInput,
      interruptActive,
      respondPermission,
      answerQuestion,
      updateActiveBot,
      endpointModels,
      requestEndpointModels,
      createBotWithKey,
      setBotApiKey,
      setBotSandbox,
      setHostAuth,
      addHostWithAuth,
      approvePairingCode,
      linkIdentities,
      unlinkIdentity,
      rejectPairingCode,
      installLibrarySkill,
      curateLibraryItem,
      getJobScratch,
      updateJobScratch,
      listJobRuns,
      runJobNow,
      updateJob,
      submitJob,
      remindDraft,
      openRemind,
      closeRemind,
      sendToChannelDraft,
      openSendToChannel,
      closeSendToChannel,
      sendToChannel,
      setKanbanContract,
      openRewindModal,
      forkFromMessage,
      rewindToMessage,
      refreshView,
      selfUpdate.updateStatus,
      selfUpdate.updatesOpen,
      selfUpdate.setUpdatesOpen,
      selfUpdate.daemonUpdatedTo,
      selfUpdate.daemonDowngraded,
      selfUpdate.checkForUpdate,
      selfUpdate.applyUpdate,
      selfUpdate.setAutoUpdate,
      selfUpdate.ackUpdateNotes,
      selfUpdate.reloadForUpdate,
      remote,
      hub,
      maintenance,
    ]
  );

  return (
    <HespaContext.Provider value={value}>
      <StreamingContext.Provider value={streamingValue}>
        <TasksContext.Provider value={tasksValue}>
          <CockpitProvider value={cockpit.value}>{children}</CockpitProvider>
        </TasksContext.Provider>
      </StreamingContext.Provider>
    </HespaContext.Provider>
  );
}
