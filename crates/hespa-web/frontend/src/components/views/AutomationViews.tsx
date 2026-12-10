import React, { useEffect, useMemo, useState } from "react";
import {
  Bell,
  BookMarked,
  ChevronDown,
  ChevronUp,
  ClipboardList,
  Clock,
  Dna,
  ExternalLink,
  FileText,
  HardDrive,
  History,
  Inbox,
  Loader2,
  MessageSquare,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  Save,
  Sparkles,
  Trash2,
  Webhook,
} from "lucide-react";
import { Badge, type BadgeProps } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/controls";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect, Textarea } from "@/components/ui/input";
import { EmptyState, LoadingState } from "@/components/ui/states";
import { DELIVER_TO_HELP } from "@/lib/channels";
import { formatDateTime, formatDuration, uuidv4 } from "@/lib/format";
import { useHespa } from "@/lib/store";
import type {
  ClientFrame,
  CreateJobSpec,
  DeliveryTarget,
  EvolutionCampaign,
  HookEvent,
  Job,
  JobAction,
  JobDelivery,
  JobKind,
  JobRun,
  JobRunOutcome,
  JobTarget,
  QuotaPolicy,
  UpdateJobSpec,
} from "@/lib/types";

const MAX_SCRATCH_BYTES = 64 * 1024;

function utf8ByteLength(text: string): number {
  return new TextEncoder().encode(text).length;
}

type ActionKindKey = JobAction["kind"];

interface RoutinePreset {
  id: string;
  label: string;
  scheduleLabel: string;
  name: string;
  kind: JobKind;
  spec: string;
  actionKind: ActionKindKey;
  delivery: JobDelivery;
  useLocalTz: boolean;
  target: JobTarget;
  preCheck: string;
  prompt: string;
  backupKeepLast: string;
}

const ROUTINE_PRESETS: RoutinePreset[] = [
  {
    id: "nightly-skill-evolution",
    label: "Nightly Skill Evolution",
    scheduleLabel: "cron · 0 3 * * *",
    name: "nightly-skill-evolution",
    kind: "cron",
    spec: "0 3 * * *",
    actionKind: "evolve_layer_a",
    delivery: "inbox_on_output",
    useLocalTz: true,
    target: "thread",
    preCheck: "",
    prompt: "",
    backupKeepLast: "7",
  },
  {
    id: "weekly-code-archive",
    label: "Weekly Code Archive",
    scheduleLabel: "cron · 0 4 * * 0",
    name: "weekly-code-archive",
    kind: "cron",
    spec: "0 4 * * 0",
    actionKind: "evolve_layer_b",
    delivery: "inbox_on_output",
    useLocalTz: true,
    target: "thread",
    preCheck: "",
    prompt: "",
    backupKeepLast: "7",
  },
  {
    id: "daily-auto-backup",
    label: "Daily Auto-Backup",
    scheduleLabel: "cron · 0 2 * * *",
    name: "daily-auto-backup",
    kind: "cron",
    spec: "0 2 * * *",
    actionKind: "backup",
    delivery: "inbox_on_output",
    useLocalTz: true,
    target: "thread",
    preCheck: "",
    prompt: "",
    backupKeepLast: "7",
  },
  {
    id: "repo-ci-watcher",
    label: "Repo CI Watcher",
    scheduleLabel: "every · 30m",
    name: "repo-ci-watcher",
    kind: "every",
    spec: "1800",
    actionKind: "bot_prompt",
    delivery: "inbox_on_output",
    useLocalTz: true,
    target: "thread",
    preCheck: "git status --porcelain",
    prompt:
      "Inspect repository changes and recent CI/test status. Summarize any failures, regressions, or blockers concisely.",
    backupKeepLast: "7",
  },
  {
    id: "evening-digest",
    label: "Evening Digest",
    scheduleLabel: "cron · 0 18 * * *",
    name: "evening-digest",
    kind: "cron",
    spec: "0 18 * * *",
    actionKind: "digest",
    delivery: "inbox_on_output",
    useLocalTz: true,
    target: "thread",
    preCheck: "",
    prompt: "",
    backupKeepLast: "7",
  },
  {
    id: "morning-brief",
    label: "Morning Brief",
    scheduleLabel: "cron · 0 8 * * 1-5",
    name: "morning-brief",
    kind: "cron",
    spec: "0 8 * * 1-5",
    actionKind: "bot_prompt",
    delivery: "channel_push",
    useLocalTz: true,
    target: "thread",
    preCheck: "",
    prompt:
      "Prepare a concise morning engineering brief covering open tasks, recent commits, and top priorities for today.",
    backupKeepLast: "7",
  },
  {
    id: "morning-epic-report",
    label: "Morning Epic Report",
    scheduleLabel: "cron · 0 7 * * 1-5",
    name: "morning-epic-report",
    kind: "cron",
    spec: "0 7 * * 1-5",
    actionKind: "epic_report",
    delivery: "channel_push",
    useLocalTz: true,
    target: "thread",
    preCheck: "",
    prompt: "",
    backupKeepLast: "7",
  },
];

const AT_SPEC_HELP = "+2h, tomorrow 09:00, fri 18:00 or ISO";
const DELIVER_TO_PLACEHOLDER = "inbox, telegram:123456, email:you@example.org";
const DELIVERY_CHANNELS: Record<string, string> = {
  telegram: "telegram",
  tg: "telegram",
  discord: "discord",
  dc: "discord",
  slack: "slack",
  matrix: "matrix",
  mx: "matrix",
  signal: "signal",
  email: "email",
  mail: "email",
};

/**
 * Light client-side check of a comma- or whitespace-separated `deliver_to` list, mirroring
 * `DeliveryTarget::parse_list`. The daemon validates fully and returns its own errors.
 */
export function parseDeliverTo(raw: string): { targets: DeliveryTarget[]; error: string | null } {
  const targets: DeliveryTarget[] = [];
  for (const part of raw.split(/[\s,]+/).map((p) => p.trim()).filter(Boolean)) {
    const sep = part.indexOf(":");
    const head = (sep >= 0 ? part.slice(0, sep) : part).trim().toLowerCase();
    const chat = sep >= 0 ? part.slice(sep + 1).trim() : null;
    let target: string;
    if ((head === "inbox" || head === "ntfy") && chat === null) {
      target = head;
    } else if (DELIVERY_CHANNELS[head]) {
      if (chat === "") {
        return { targets, error: `Delivery target "${part}" has an empty chat id` };
      }
      target = chat === null ? DELIVERY_CHANNELS[head] : `${DELIVERY_CHANNELS[head]}:${chat}`;
    } else {
      return {
        targets,
        error: `Unknown delivery target "${part}" (use ${DELIVER_TO_HELP})`,
      };
    }
    if (!targets.includes(target)) targets.push(target);
  }
  return { targets, error: null };
}

function deliverToLabel(job: Job): string {
  return job.deliver_to && job.deliver_to.length > 0 ? job.deliver_to.join(", ") : "inbox";
}

function timezoneLabel(job: Job): string {
  if (job.timezone) return job.timezone;
  return effectiveLocalTz(job) ? "Local" : "UTC";
}

/** Long local date-time with weekday, e.g. "Fri, Dec 12, 18:00". */
function formatLongDateTime(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleString([], {
    weekday: "short",
    month: "short",
    day: "numeric",
    year: d.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** "in 2h 5m" style distance from now; empty for past or invalid times. */
function formatFromNow(iso: string | null | undefined): string {
  if (!iso) return "";
  const ms = new Date(iso).getTime() - Date.now();
  if (!Number.isFinite(ms) || ms <= 0) return "";
  const mins = Math.round(ms / 60_000);
  if (mins < 1) return "in under a minute";
  if (mins < 60) return `in ${mins}m`;
  const hours = Math.floor(mins / 60);
  const restMins = mins % 60;
  if (hours < 48) return `in ${hours}h${restMins ? ` ${restMins}m` : ""}`;
  const days = Math.floor(hours / 24);
  const restHours = hours % 24;
  return `in ${days}d${restHours ? ` ${restHours}h` : ""}`;
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function effectiveAction(job: Job): JobAction {
  return job.action ?? { kind: "bot_prompt" };
}

function effectiveDelivery(job: Job): JobDelivery {
  return job.delivery ?? "inbox_on_output";
}

function effectiveLocalTz(job: Job): boolean {
  return job.use_local_tz ?? true;
}

function actionBadgeMeta(
  action: JobAction,
  campaigns: EvolutionCampaign[]
): { label: string; variant: BadgeProps["variant"] } {
  switch (action.kind) {
    case "bot_prompt":
      return { label: "Bot Prompt", variant: "secondary" };
    case "evolve_layer_a":
      return { label: "Evo · Layer A", variant: "info" };
    case "evolve_layer_b": {
      const camp = campaigns.find((c) => c.id === action.campaign_id);
      const short = camp ? camp.name : action.campaign_id.slice(0, 8);
      return { label: `Evo · Layer B (${short})`, variant: "info" };
    }
    case "backup": {
      const keep = action.keep_last ? ` · keep ${action.keep_last}` : "";
      return { label: `Auto Backup${keep}`, variant: "success" };
    }
    case "playbook_queue":
      return { label: `Playbook · ${action.playbook}`, variant: "warning" };
    case "epic_report":
      return {
        label: action.board ? `Epic Report · ${action.board}` : "Epic Report · all boards",
        variant: "info",
      };
    case "reminder":
      return { label: "Reminder", variant: "info" };
    case "digest":
      return { label: action.summarize ? "Digest · summarized" : "Digest", variant: "info" };
    case "memory_review":
      return { label: "Memory Review", variant: "info" };
  }
}

function deliveryLabel(delivery: JobDelivery): string {
  switch (delivery) {
    case "silent":
      return "Silent";
    case "inbox_on_output":
      return "Inbox on Output";
    case "inbox_always":
      return "Inbox Always";
    case "channel_push":
      return "Channel Push";
    case "digest":
      return "Digest";
  }
}

function outcomeBadgeMeta(outcome: JobRunOutcome): {
  label: string;
  variant: BadgeProps["variant"];
} {
  switch (outcome) {
    case "running":
      return { label: "running", variant: "info" };
    case "succeeded":
      return { label: "ok", variant: "success" };
    case "nothing_to_do":
      return { label: "nothing", variant: "secondary" };
    case "skipped_pre_check":
      return { label: "skipped precheck", variant: "outline" };
    case "skipped_quota":
      return { label: "skipped quota", variant: "warning" };
    case "skipped_active_hours":
      return { label: "skipped hours", variant: "outline" };
    case "skipped_idle_guard":
      return { label: "skipped idle", variant: "outline" };
    case "failed":
      return { label: "failed", variant: "destructive" };
  }
}

const KIND_EXAMPLES: JobKind[] = ["cron", "every", "heartbeat", "file_watch", "webhook"];

function specPlaceholder(kind: JobKind): string {
  switch (kind) {
    case "cron":
      return "0 3 * * *";
    case "every":
      return "1800";
    case "heartbeat":
      return "900";
    case "file_watch":
      return "/path/to/watch";
    case "at":
      return "tomorrow 09:00";
    case "webhook":
      return "webhook";
    case "feed_watch":
      return "https://example.com/feed.xml every=30m";
    case "calendar_watch":
      return "https://example.com/team.ics lead=60m";
  }
}

/** Feed / calendar watches accept only these actions (the daemon rejects others). */
const WATCH_ACTIONS: ActionKindKey[] = ["bot_prompt", "reminder"];

function isWatchKind(kind: JobKind): boolean {
  return kind === "feed_watch" || kind === "calendar_watch";
}

/** Kinds whose spec must be typed by the user (no usable default). */
const EMPTY_SPEC_KINDS: JobKind[] = ["at", "feed_watch", "calendar_watch"];

const WATCH_SPEC_HELP: Partial<Record<JobKind, string>> = {
  feed_watch:
    "RSS/Atom URL, then optional every=30m · mode=batch|per_item · max=10. The first poll only records existing items; new items wake the bot as untrusted content.",
  calendar_watch:
    "iCalendar URL (https/webcal) or absolute .ics path, then optional every=15m · lead=60m · mode=reminder|briefing · window=24h. With the Reminder action the list is sent as plain text (0 tokens).",
};

export function JobsView() {
  const {
    jobs,
    jobRuns,
    bots,
    playbooks,
    kanbanTasks,
    evolutionCampaigns,
    jobScratches,
    jobScratchLoading,
    getJobScratch,
    updateJobScratch,
    listJobRuns,
    runJobNow,
    submitJob,
    openRemind,
    selectSession,
    sendFrame,
    confirmAction,
    showToast,
    setRecipesOpen,
    loadedLists,
  } = useHespa();

  const [tab, setTab] = useState<"routines" | "history">("routines");
  const [historyFilterJobId, setHistoryFilterJobId] = useState<string>("all");

  // Unified Create / Edit Routine dialog state
  const [formOpen, setFormOpen] = useState(false);
  const [editingJob, setEditingJob] = useState<Job | null>(null);
  const [activePresetId, setActivePresetId] = useState<string | null>(null);

  const [botId, setBotId] = useState(bots[0]?.id || "");
  const [name, setName] = useState("");
  const [kind, setKind] = useState<JobKind>("cron");
  const [spec, setSpec] = useState("0 3 * * *");
  const [useLocalTz, setUseLocalTz] = useState(true);
  const [actionKind, setActionKind] = useState<ActionKindKey>("bot_prompt");
  const [target, setTarget] = useState<JobTarget>("thread");
  const [prompt, setPrompt] = useState("");
  const [campaignId, setCampaignId] = useState("");
  const [backupDestDir, setBackupDestDir] = useState("");
  const [backupKeepLast, setBackupKeepLast] = useState("7");
  const [playbookSlug, setPlaybookSlug] = useState("");
  const [epicReportBoard, setEpicReportBoard] = useState("");
  const [delivery, setDelivery] = useState<JobDelivery>("inbox_on_output");
  const [quotaPolicy, setQuotaPolicy] = useState<QuotaPolicy>("skip_when_high");
  const [activeHours, setActiveHours] = useState("");
  const [preCheck, setPreCheck] = useState("");
  const [idleOnly, setIdleOnly] = useState(false);
  const [timezone, setTimezone] = useState("");
  const [deliverTo, setDeliverTo] = useState("");
  const [digestSummarize, setDigestSummarize] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  // Private Job Scratchpad state
  const [openScratches, setOpenScratches] = useState<Record<string, boolean>>({});
  const [scratchDrafts, setScratchDrafts] = useState<Record<string, string>>({});
  const [scratchDirty, setScratchDirty] = useState<Record<string, boolean>>({});

  useEffect(() => {
    if (!botId && bots[0]?.id) {
      setBotId(bots[0].id);
    }
  }, [botId, bots]);

  useEffect(() => {
    setScratchDrafts((prev) => {
      let changed = false;
      const next = { ...prev };
      for (const [jid, text] of Object.entries(jobScratches)) {
        if (!scratchDirty[jid] && next[jid] !== text) {
          next[jid] = text;
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [jobScratches, scratchDirty]);

  const latestRunByJob = useMemo(() => {
    const map: Record<string, JobRun> = {};
    for (const run of jobRuns) {
      if (!map[run.job_id]) {
        map[run.job_id] = run;
      }
    }
    return map;
  }, [jobRuns]);

  const filteredRuns = useMemo(() => {
    if (historyFilterJobId === "all") return jobRuns;
    return jobRuns.filter((r) => r.job_id === historyFilterJobId);
  }, [jobRuns, historyFilterJobId]);

  const enabledCount = useMemo(() => jobs.filter((j) => j.enabled).length, [jobs]);

  const kanbanBoards = useMemo(() => {
    const set = new Set<string>(["default"]);
    for (const t of kanbanTasks) {
      const b = t.board?.trim();
      if (b) set.add(b);
    }
    return Array.from(set).sort((a, b) => a.localeCompare(b));
  }, [kanbanTasks]);

  const resetFormForCreate = () => {
    setEditingJob(null);
    setActivePresetId(null);
    setBotId(bots[0]?.id || "");
    setName("");
    setKind("every");
    setSpec("1800");
    setUseLocalTz(true);
    setActionKind("bot_prompt");
    setTarget("thread");
    setPrompt("");
    setCampaignId(evolutionCampaigns[0]?.id || "");
    setBackupDestDir("");
    setBackupKeepLast("7");
    setPlaybookSlug(playbooks[0]?.slug || "");
    setEpicReportBoard("");
    setDelivery("inbox_on_output");
    setQuotaPolicy("skip_when_high");
    setActiveHours("");
    setPreCheck("");
    setIdleOnly(false);
    setTimezone("");
    setDeliverTo("");
    setDigestSummarize(false);
    setFormError(null);
    setSubmitting(false);
  };

  const applyPreset = (preset: RoutinePreset) => {
    setActivePresetId(preset.id);
    setName(preset.name);
    setKind(preset.kind);
    setSpec(preset.spec);
    setUseLocalTz(preset.useLocalTz);
    setActionKind(preset.actionKind);
    setTarget(preset.target);
    setDelivery(preset.delivery);
    setPreCheck(preset.preCheck);
    setPrompt(preset.prompt);
    setActiveHours("");
    setIdleOnly(false);
    setQuotaPolicy("skip_when_high");
    if (preset.actionKind === "evolve_layer_b") {
      setCampaignId(evolutionCampaigns[0]?.id || "");
    }
    if (preset.actionKind === "backup") {
      setBackupDestDir("");
      setBackupKeepLast(preset.backupKeepLast);
    }
    if (preset.actionKind === "playbook_queue") {
      setPlaybookSlug(playbooks[0]?.slug || "");
    }
    if (preset.actionKind === "epic_report") {
      setEpicReportBoard("");
    }
    if (preset.actionKind === "digest") {
      setDigestSummarize(false);
    }
  };

  const openCreateDialog = (preset?: RoutinePreset) => {
    resetFormForCreate();
    if (preset) {
      applyPreset(preset);
    }
    setFormOpen(true);
  };

  const openEditDialog = (job: Job) => {
    const act = effectiveAction(job);
    setEditingJob(job);
    setActivePresetId(null);
    setBotId(job.bot_id);
    setName(job.name);
    setKind(job.kind);
    setSpec(job.spec);
    setUseLocalTz(effectiveLocalTz(job));
    setActionKind(act.kind);
    setTarget(job.target || "thread");
    setPrompt(job.prompt || "");
    setCampaignId(act.kind === "evolve_layer_b" ? act.campaign_id : evolutionCampaigns[0]?.id || "");
    setBackupDestDir(act.kind === "backup" ? act.dest_dir || "" : "");
    setBackupKeepLast(
      act.kind === "backup" && act.keep_last != null ? String(act.keep_last) : "7"
    );
    setPlaybookSlug(
      act.kind === "playbook_queue" ? act.playbook : playbooks[0]?.slug || ""
    );
    setEpicReportBoard(act.kind === "epic_report" ? act.board || "" : "");
    setDelivery(effectiveDelivery(job));
    setQuotaPolicy(job.quota_policy || "skip_when_high");
    setActiveHours(job.active_hours || "");
    setPreCheck(job.pre_check_cmd || "");
    setIdleOnly(Boolean(job.idle_only));
    setTimezone(job.timezone || "");
    setDeliverTo((job.deliver_to || []).join(", "));
    setDigestSummarize(act.kind === "digest" && Boolean(act.summarize));
    setFormError(null);
    setSubmitting(false);
    setFormOpen(true);
  };

  const toggleScratchpad = (jobId: string) => {
    const opening = !openScratches[jobId];
    setOpenScratches((prev) => ({ ...prev, [jobId]: opening }));
    if (opening) {
      setScratchDirty((prev) => ({ ...prev, [jobId]: false }));
      getJobScratch(jobId);
    }
  };

  const buildActionPayload = (): JobAction | null => {
    switch (actionKind) {
      case "bot_prompt":
        return { kind: "bot_prompt" };
      case "evolve_layer_a":
        return { kind: "evolve_layer_a" };
      case "evolve_layer_b": {
        const cid = campaignId.trim();
        if (!cid) {
          showToast("Select or enter an Evolution campaign ID", false);
          return null;
        }
        return { kind: "evolve_layer_b", campaign_id: cid };
      }
      case "backup": {
        const dest = backupDestDir.trim() || null;
        const parsedKeep = backupKeepLast.trim() ? Number(backupKeepLast.trim()) : null;
        const keepLast =
          parsedKeep != null && Number.isFinite(parsedKeep) && parsedKeep > 0
            ? Math.floor(parsedKeep)
            : null;
        return { kind: "backup", dest_dir: dest, keep_last: keepLast };
      }
      case "playbook_queue": {
        const slug = playbookSlug.trim();
        if (!slug) {
          showToast("Select or enter a Playbook slug", false);
          return null;
        }
        return { kind: "playbook_queue", playbook: slug };
      }
      case "epic_report":
        return { kind: "epic_report", board: epicReportBoard.trim() || null };
      case "reminder":
        return { kind: "reminder" };
      case "digest":
        return { kind: "digest", summarize: digestSummarize };
      case "memory_review":
        return { kind: "memory_review" };
    }
  };

  const handleSubmitForm = (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    setFormError(null);
    const cleanName = name.trim();
    const cleanSpec = spec.trim() || specPlaceholder(kind);
    if (!cleanName || !cleanSpec) return;

    if (isWatchKind(kind) && !WATCH_ACTIONS.includes(actionKind)) {
      setFormError("Feed and calendar watches support only the Bot Prompt and Reminder actions");
      return;
    }
    if (actionKind === "bot_prompt" && !prompt.trim()) {
      setFormError("Prompt is required for Bot Prompt routines");
      return;
    }
    if (actionKind === "reminder" && !prompt.trim()) {
      setFormError("Reminder text is required");
      return;
    }

    const parsedTargets = parseDeliverTo(deliverTo);
    if (parsedTargets.error) {
      setFormError(parsedTargets.error);
      return;
    }

    const builtAction = buildActionPayload();
    if (!builtAction) return;

    const cleanActiveHours = activeHours.trim() ? activeHours.trim() : null;
    const cleanPreCheck = preCheck.trim() ? preCheck.trim() : null;
    const cleanTimezone = timezone.trim() || null;
    const cleanPrompt =
      actionKind === "bot_prompt" || actionKind === "reminder"
        ? prompt.trim()
        : actionKind === "digest" && digestSummarize
          ? prompt.trim()
          : "";

    let frame: ClientFrame;
    let match: (job: Job) => boolean;
    let doneMessage: string;

    if (editingJob) {
      // Explicit null clears active_hours / pre_check_cmd / timezone via double-option deserialization
      const patch: UpdateJobSpec = {
        name: cleanName,
        kind,
        spec: cleanSpec,
        prompt: cleanPrompt,
        target,
        active_hours: cleanActiveHours,
        idle_only: idleOnly,
        pre_check_cmd: cleanPreCheck,
        quota_policy: quotaPolicy,
        action: builtAction,
        delivery,
        use_local_tz: useLocalTz,
        timezone: cleanTimezone,
        deliver_to: parsedTargets.targets,
      };
      const jobId = editingJob.id;
      frame = { type: "update_job", job_id: jobId, spec: patch };
      match = (j) => j.id === jobId;
      doneMessage = `Updated routine "${cleanName}"`;
    } else {
      const chosenBot = botId || bots[0]?.id;
      if (!chosenBot) {
        setFormError("Create a bot first before scheduling a routine");
        return;
      }
      const createSpec: CreateJobSpec = {
        bot_id: chosenBot,
        name: cleanName,
        kind,
        spec: cleanSpec,
        prompt: cleanPrompt,
        target,
        active_hours: cleanActiveHours,
        idle_only: idleOnly || kind === "heartbeat",
        pre_check_cmd: cleanPreCheck,
        quota_policy: quotaPolicy,
        action: builtAction,
        delivery,
        use_local_tz: useLocalTz,
        timezone: cleanTimezone,
        deliver_to: parsedTargets.targets,
      };
      const knownIds = new Set(jobs.map((j) => j.id));
      frame = { type: "create_job", spec: createSpec };
      match = (j) => !knownIds.has(j.id) && j.bot_id === chosenBot && j.name === cleanName;
      doneMessage = `Created routine "${cleanName}"`;
    }

    setSubmitting(true);
    submitJob(frame, match)
      .then((job) => {
        setFormOpen(false);
        setEditingJob(null);
        const next =
          job.kind === "at" && job.next_run_at ? ` · runs ${formatLongDateTime(job.next_run_at)}` : "";
        showToast(`${doneMessage}${next}`, true);
      })
      .catch((err: unknown) => setFormError(errorText(err)))
      .finally(() => setSubmitting(false));
  };

  const handleRefreshAll = () => {
    sendFrame({ type: "list_jobs", bot_id: null });
    listJobRuns(historyFilterJobId === "all" ? null : historyFilterJobId, 50);
  };

  const openRoutineHistory = (jobId: string) => {
    setHistoryFilterJobId(jobId);
    setTab("history");
    listJobRuns(jobId, 50);
  };

  const handleOpenRunSession = (run: JobRun) => {
    if (!run.session_id) return;
    sendFrame({ type: "list_sessions", bot_id: run.bot_id }, { silent: true });
    selectSession(run.bot_id, run.session_id);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Header Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3 sm:px-6">
        <div className="flex flex-wrap items-center gap-3">
          <div className="flex items-center gap-2">
            <span className="text-sm font-semibold tracking-tight text-foreground">
              Routines &amp; Jobs
            </span>
            <span className="font-mono text-xs text-muted-foreground tabular-nums">
              {enabledCount}/{jobs.length} active
            </span>
          </div>

          <div
            role="tablist"
            aria-label="Routines view sections"
            className="inline-flex items-center rounded-lg border border-border bg-secondary/50 p-0.5"
          >
            <button
              type="button"
              role="tab"
              aria-selected={tab === "routines"}
              onClick={() => setTab("routines")}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer ${
                tab === "routines"
                  ? "bg-background text-foreground shadow-xs"
                  : "text-muted-foreground hover:text-foreground"
              }`}
            >
              <Clock className="h-3.5 w-3.5" />
              Routines
              <span className="font-mono text-[10px] opacity-75 tabular-nums">{jobs.length}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={tab === "history"}
              onClick={() => {
                setTab("history");
                listJobRuns(historyFilterJobId === "all" ? null : historyFilterJobId, 50);
              }}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer ${
                tab === "history"
                  ? "bg-background text-foreground shadow-xs"
                  : "text-muted-foreground hover:text-foreground"
              }`}
            >
              <History className="h-3.5 w-3.5" />
              Run History
              <span className="font-mono text-[10px] opacity-75 tabular-nums">
                {jobRuns.length}
              </span>
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" size="sm" onClick={handleRefreshAll}>
            <RefreshCw className="h-3.5 w-3.5" />
            Refresh
          </Button>
          <Button variant="outline" size="sm" onClick={() => setRecipesOpen(true)}>
            <Sparkles className="h-3.5 w-3.5" />
            Recipes
          </Button>
          <Button variant="outline" size="sm" onClick={() => openRemind()}>
            <Bell className="h-3.5 w-3.5" />
            Remind Me
          </Button>
          <Button variant="default" size="sm" onClick={() => openCreateDialog()}>
            <Plus className="h-3.5 w-3.5" />
            New Routine
          </Button>
        </div>
      </div>

      {/* Main Scrollable Content */}
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6">
        {tab === "routines" ? (
          <div className="mx-auto max-w-4xl space-y-2.5">
            {!loadedLists.has("jobs") ? (
              <LoadingState label="Loading routines…" />
            ) : jobs.length === 0 ? (
              <div className="rounded-xl border border-dashed border-border bg-card/40 px-6 py-12 text-center space-y-4">
                <div className="space-y-1">
                  <div className="text-sm font-medium text-foreground">
                    No routines or scheduled jobs yet
                  </div>
                  <p className="text-xs text-muted-foreground">
                    Start with a 1-click preset or create a custom cron, interval, heartbeat,
                    webhook, or file-watch routine.
                  </p>
                </div>
                <div className="flex flex-wrap items-center justify-center gap-1.5 pt-1">
                  {ROUTINE_PRESETS.map((preset) => (
                    <Button
                      key={preset.id}
                      type="button"
                      variant="outline"
                      size="xs"
                      onClick={() => openCreateDialog(preset)}
                    >
                      <Sparkles className="h-3 w-3 text-muted-foreground" />
                      {preset.label}
                    </Button>
                  ))}
                </div>
              </div>
            ) : (
              jobs.map((job) => {
                const bot = bots.find((b) => b.id === job.bot_id);
                const action = effectiveAction(job);
                const deliveryPolicy = effectiveDelivery(job);
                const isLocalTz = effectiveLocalTz(job);
                const actionMeta = actionBadgeMeta(action, evolutionCampaigns);
                const latestRun = latestRunByJob[job.id];
                const isRunningNow = latestRun?.outcome === "running";

                const isScratchOpen = Boolean(openScratches[job.id]);
                const isLoadingScratch = Boolean(jobScratchLoading[job.id]);
                const scratchVal =
                  job.id in scratchDrafts ? scratchDrafts[job.id] : jobScratches[job.id] ?? "";
                const scratchBytes = utf8ByteLength(scratchVal);
                const overCap = scratchBytes > MAX_SCRATCH_BYTES;
                const nearCap = !overCap && scratchBytes > MAX_SCRATCH_BYTES * 0.85;

                return (
                  <div
                    key={job.id}
                    className={`rounded-xl border border-border bg-card p-4 space-y-2.5 transition-opacity ${
                      job.enabled ? "" : "opacity-75"
                    }`}
                  >
                    <div className="flex flex-wrap items-start justify-between gap-3">
                      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                        <span className="text-sm font-semibold text-foreground">{job.name}</span>
                        {!job.enabled && <Badge variant="outline">Paused</Badge>}
                        <Badge variant={actionMeta.variant}>{actionMeta.label}</Badge>
                        <Badge variant="outline">
                          {job.kind} · {job.spec}
                        </Badge>
                        <Badge variant="secondary" title="Time zone">
                          {job.timezone || (isLocalTz ? "Local" : "UTC")}
                        </Badge>
                        <Badge variant="outline">{deliveryLabel(deliveryPolicy)}</Badge>
                        {bot && <Badge variant="secondary">{bot.name}</Badge>}
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        <Button
                          type="button"
                          variant="outline"
                          size="xs"
                          disabled={isRunningNow}
                          onClick={() => runJobNow(job.id)}
                          title="Run this routine immediately"
                        >
                          {isRunningNow ? (
                            <Loader2 className="h-3 w-3 animate-spin" />
                          ) : (
                            <Play className="h-3 w-3" />
                          )}
                          Run Now
                        </Button>
                        <Button
                          type="button"
                          variant="outline"
                          size="xs"
                          onClick={() => openEditDialog(job)}
                          title="Edit routine"
                        >
                          <Pencil className="h-3 w-3" />
                          Edit
                        </Button>
                        <Button
                          type="button"
                          variant={isScratchOpen ? "secondary" : "outline"}
                          size="xs"
                          onClick={() => toggleScratchpad(job.id)}
                        >
                          <FileText className="h-3 w-3" />
                          Scratchpad
                          {isScratchOpen ? (
                            <ChevronUp className="h-3 w-3" />
                          ) : (
                            <ChevronDown className="h-3 w-3" />
                          )}
                        </Button>
                        <div className="inline-flex items-center gap-1.5 pl-0.5">
                          <Switch
                            checked={job.enabled}
                            aria-label={job.enabled ? "Pause routine" : "Resume routine"}
                            title={job.enabled ? "Pause routine" : "Resume routine"}
                            onCheckedChange={(checked) =>
                              sendFrame({ type: "toggle_job", job_id: job.id, enabled: checked })
                            }
                          />
                        </div>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="hover:text-destructive"
                          onClick={() =>
                            confirmAction({
                              title: `Delete Routine "${job.name}"`,
                              description: `Permanently remove routine "${job.name}" (${job.kind}) and its run history?`,
                              confirmLabel: "Delete Routine",
                              destructive: true,
                              onConfirm: () => sendFrame({ type: "delete_job", job_id: job.id }),
                            })
                          }
                          aria-label="Delete routine"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                    </div>

                    {/* Action description / prompt */}
                    {action.kind === "bot_prompt" && job.prompt && (
                      <p className="text-xs text-muted-foreground whitespace-pre-wrap leading-relaxed">
                        {job.prompt}
                      </p>
                    )}
                    {action.kind === "evolve_layer_a" && (
                      <p className="text-xs text-muted-foreground">
                        Mines open friction episodes and runs a read-only skill reflection turn only
                        when actionable friction exists.
                      </p>
                    )}
                    {action.kind === "evolve_layer_b" && (
                      <p className="font-mono text-[11px] text-muted-foreground">
                        campaign: {action.campaign_id}
                      </p>
                    )}
                    {action.kind === "backup" && (
                      <p className="font-mono text-[11px] text-muted-foreground">
                        dest: {action.dest_dir || "<data_dir>/backups"}
                        {action.keep_last != null ? ` · keep_last: ${action.keep_last}` : ""}
                      </p>
                    )}
                    {action.kind === "playbook_queue" && (
                      <p className="font-mono text-[11px] text-muted-foreground">
                        playbook: {action.playbook}
                      </p>
                    )}
                    {action.kind === "epic_report" && (
                      <p className="font-mono text-[11px] text-muted-foreground">
                        board: {action.board || "all boards"}
                      </p>
                    )}
                    {action.kind === "reminder" && job.prompt && (
                      <p className="text-xs text-muted-foreground whitespace-pre-wrap leading-relaxed">
                        {job.prompt}
                      </p>
                    )}
                    {action.kind === "digest" && (
                      <p className="text-xs text-muted-foreground whitespace-pre-wrap leading-relaxed">
                        {action.summarize
                          ? "Bot summary of new unread Inbox items since the previous digest."
                          : "List of new unread Inbox items since the previous digest (no LLM call)."}
                        {action.summarize && job.prompt ? ` Extra instructions: ${job.prompt}` : ""}
                      </p>
                    )}

                    {/* Metadata & latest run strip */}
                    <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                      <div className="flex flex-wrap items-center gap-3 font-mono text-[11px] text-muted-foreground">
                        {action.kind === "bot_prompt" && <span>target: {job.target}</span>}
                        {deliveryPolicy !== "silent" && <span>to: {deliverToLabel(job)}</span>}
                        {job.timezone && <span>tz: {timezoneLabel(job)}</span>}
                        {job.active_hours && <span>hours: {job.active_hours}</span>}
                        {job.idle_only && <span>idle-only</span>}
                        {job.pre_check_cmd && <span>pre-check: {job.pre_check_cmd}</span>}
                        {job.next_run_at && <span>next: {formatDateTime(job.next_run_at)}</span>}
                        {job.last_run_at && <span>last: {formatDateTime(job.last_run_at)}</span>}
                        {job.kind === "webhook" && <span>POST /hooks/{job.id}</span>}
                      </div>

                      {latestRun && (
                        <button
                          type="button"
                          onClick={() => openRoutineHistory(job.id)}
                          title="Inspect run history for this routine"
                          className="inline-flex items-center gap-1.5 rounded-md border border-border bg-secondary/40 px-2 py-0.5 font-mono text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground transition-colors cursor-pointer"
                        >
                          <History className="h-3 w-3" />
                          <span>{outcomeBadgeMeta(latestRun.outcome).label}</span>
                          {latestRun.duration_ms != null && (
                            <span className="tabular-nums">
                              · {formatDuration(latestRun.duration_ms)}
                            </span>
                          )}
                        </button>
                      )}
                    </div>

                    {isScratchOpen && (
                      <div className="mt-2 rounded-lg border border-border bg-muted/25 p-3 space-y-2.5">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex items-center gap-2">
                            <span className="text-xs font-medium text-foreground">
                              Private Job Scratchpad
                            </span>
                            {isLoadingScratch && (
                              <span className="inline-flex items-center gap-1 text-[11px] text-muted-foreground">
                                <Loader2 className="h-3 w-3 animate-spin" />
                                Loading…
                              </span>
                            )}
                          </div>
                          <span
                            className={`font-mono text-[11px] tabular-nums ${
                              overCap
                                ? "text-destructive font-medium"
                                : nearCap
                                  ? "text-amber-500"
                                  : "text-muted-foreground"
                            }`}
                          >
                            {scratchVal.length.toLocaleString()} chars ·{" "}
                            {(scratchBytes / 1024).toFixed(1)} / 64 KiB
                          </span>
                        </div>
                        <Textarea
                          rows={5}
                          value={scratchVal}
                          onChange={(e) => {
                            setScratchDrafts((prev) => ({ ...prev, [job.id]: e.target.value }));
                            setScratchDirty((prev) => ({ ...prev, [job.id]: true }));
                          }}
                          className="font-mono text-xs leading-relaxed"
                          placeholder="Persistent private state & notes carried across runs of this job…"
                        />
                        <div className="flex items-center justify-between gap-2">
                          <span className="text-[11px] text-muted-foreground">
                            {overCap
                              ? "Exceeds 64 KiB limit — trim content before saving."
                              : "Injected exclusively into this job's runs (max 64 KiB)."}
                          </span>
                          <div className="flex items-center gap-2">
                            <Button
                              type="button"
                              variant="outline"
                              size="xs"
                              disabled={isLoadingScratch}
                              onClick={() => {
                                setScratchDirty((prev) => ({ ...prev, [job.id]: false }));
                                getJobScratch(job.id);
                              }}
                            >
                              <RefreshCw className="h-3 w-3" />
                              Reload
                            </Button>
                            <Button
                              type="button"
                              variant="default"
                              size="xs"
                              disabled={overCap || isLoadingScratch}
                              onClick={() => {
                                if (updateJobScratch(job.id, scratchVal)) {
                                  setScratchDirty((prev) => ({ ...prev, [job.id]: false }));
                                }
                              }}
                            >
                              <Save className="h-3 w-3" />
                              Save Scratchpad
                            </Button>
                          </div>
                        </div>
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        ) : (
          /* Run History Tab */
          <div className="mx-auto max-w-4xl space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <label className="text-xs font-medium text-muted-foreground" htmlFor="run-filter">
                  Routine
                </label>
                <NativeSelect
                  id="run-filter"
                  value={historyFilterJobId}
                  onChange={(e) => {
                    const next = e.target.value;
                    setHistoryFilterJobId(next);
                    listJobRuns(next === "all" ? null : next, 50);
                  }}
                  className="h-8 w-56 text-xs"
                >
                  <option value="all">All Routines ({jobRuns.length})</option>
                  {jobs.map((j) => (
                    <option key={j.id} value={j.id}>
                      {j.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
              <span className="font-mono text-xs text-muted-foreground tabular-nums">
                Showing {filteredRuns.length} {filteredRuns.length === 1 ? "run" : "runs"}
              </span>
            </div>

            {filteredRuns.length === 0 ? (
              <div className="rounded-xl border border-dashed border-border bg-card/40 py-14 text-center text-xs text-muted-foreground">
                No execution history recorded yet. Trigger a routine with{" "}
                <span className="font-medium text-foreground">Run Now</span> or wait for its next
                scheduled tick.
              </div>
            ) : (
              <div className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-card">
                {filteredRuns.map((run) => {
                  const job = jobs.find((j) => j.id === run.job_id);
                  const bot = bots.find((b) => b.id === run.bot_id);
                  const meta = outcomeBadgeMeta(run.outcome);
                  return (
                    <div
                      key={run.id}
                      className="flex flex-col gap-1.5 px-4 py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
                    >
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <Badge variant={meta.variant}>
                            {run.outcome === "running" && (
                              <Loader2 className="h-2.5 w-2.5 animate-spin" />
                            )}
                            {meta.label}
                          </Badge>
                          <span className="truncate text-xs font-semibold text-foreground">
                            {job?.name || run.job_id.slice(0, 8)}
                          </span>
                          <Badge variant="outline">{run.trigger}</Badge>
                          {bot && <Badge variant="secondary">{bot.name}</Badge>}
                        </div>
                        {run.summary && (
                          <p className="text-xs text-muted-foreground line-clamp-2">
                            {run.summary}
                          </p>
                        )}
                      </div>

                      <div className="flex shrink-0 flex-wrap items-center gap-2.5 font-mono text-[11px] text-muted-foreground tabular-nums">
                        <span>{formatDateTime(run.started_at)}</span>
                        <span>
                          {run.duration_ms != null
                            ? formatDuration(run.duration_ms)
                            : run.outcome === "running"
                              ? "running…"
                              : "—"}
                        </span>
                        {run.session_id && (
                          <Button
                            type="button"
                            variant="outline"
                            size="xs"
                            onClick={() => handleOpenRunSession(run)}
                          >
                            <ExternalLink className="h-3 w-3" />
                            Session
                          </Button>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Unified Create / Edit Routine Dialog */}
      <Dialog
        open={formOpen}
        onOpenChange={(open) => {
          setFormOpen(open);
          if (!open) {
            setEditingJob(null);
            setFormError(null);
          }
        }}
      >
        <DialogContent className="max-w-2xl">
          <DialogHeader>
            <DialogTitle>
              {editingJob ? `Edit Routine · ${editingJob.name}` : "New Routine"}
            </DialogTitle>
            <DialogDescription>
              {editingJob
                ? "Update schedule, timezone, action, delivery policy, or guardrails in place."
                : "Configure a scheduled routine, system automation, webhook, or file watcher."}
            </DialogDescription>
          </DialogHeader>

          {/* 1-Click Routine Presets bar (only when creating a new routine) */}
          {!editingJob && (
            <div className="space-y-1.5">
              <div className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                1-Click Presets
              </div>
              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
                {ROUTINE_PRESETS.map((preset) => {
                  const selected = activePresetId === preset.id;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      onClick={() => applyPreset(preset)}
                      className={`flex flex-col items-start rounded-lg border px-2.5 py-2 text-left transition-colors cursor-pointer ${
                        selected
                          ? "border-primary bg-accent text-foreground"
                          : "border-border bg-secondary/40 text-foreground hover:bg-accent/60"
                      }`}
                    >
                      <span className="flex items-center gap-1.5 text-xs font-medium">
                        {preset.actionKind === "evolve_layer_a" ||
                        preset.actionKind === "evolve_layer_b" ? (
                          <Dna className="h-3 w-3 text-muted-foreground" />
                        ) : preset.actionKind === "backup" ? (
                          <HardDrive className="h-3 w-3 text-muted-foreground" />
                        ) : preset.actionKind === "playbook_queue" ? (
                          <BookMarked className="h-3 w-3 text-muted-foreground" />
                        ) : preset.actionKind === "epic_report" ? (
                          <ClipboardList className="h-3 w-3 text-muted-foreground" />
                        ) : preset.actionKind === "digest" ? (
                          <Inbox className="h-3 w-3 text-muted-foreground" />
                        ) : preset.actionKind === "reminder" ? (
                          <Bell className="h-3 w-3 text-muted-foreground" />
                        ) : (
                          <MessageSquare className="h-3 w-3 text-muted-foreground" />
                        )}
                        <span className="truncate">{preset.label}</span>
                      </span>
                      <span className="mt-0.5 font-mono text-[10px] text-muted-foreground">
                        {preset.scheduleLabel}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          <form onSubmit={handleSubmitForm} className="space-y-3">
            {/* Name + Bot */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium">Name</label>
                <Input
                  required
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="nightly-skill-evolution"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Bot</label>
                <NativeSelect
                  value={botId}
                  disabled={Boolean(editingJob)}
                  onChange={(e) => setBotId(e.target.value)}
                >
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
            </div>

            {/* Action Type + Delivery Policy */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium">Action Type</label>
                <NativeSelect
                  value={actionKind}
                  onChange={(e) => {
                    const next = e.target.value as ActionKindKey;
                    setActionKind(next);
                    if (next === "evolve_layer_b" && !campaignId && evolutionCampaigns[0]?.id) {
                      setCampaignId(evolutionCampaigns[0].id);
                    }
                    if (next === "playbook_queue" && !playbookSlug && playbooks[0]?.slug) {
                      setPlaybookSlug(playbooks[0].slug);
                    }
                  }}
                >
                  <option value="bot_prompt">Bot Prompt</option>
                  <option value="reminder">Reminder (fixed text)</option>
                  {!isWatchKind(kind) && (
                    <>
                      <option value="digest">Inbox Digest</option>
                      <option value="evolve_layer_a">Evolution · Layer A (Skills)</option>
                      <option value="evolve_layer_b">Evolution · Layer B (Code Archive)</option>
                      <option value="backup">Auto Backup</option>
                      <option value="playbook_queue">Playbook Queue</option>
                      <option value="epic_report">Epic Report (Kanban digest)</option>
                      <option value="memory_review">
                        Memory Review (flag stale / contradicting facts)
                      </option>
                    </>
                  )}
                </NativeSelect>
                {isWatchKind(kind) && (
                  <p className="text-[11px] text-muted-foreground">
                    Feed and calendar watches run a Bot Prompt with the new content, or send it as a plain Reminder.
                  </p>
                )}
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Delivery Policy</label>
                <NativeSelect
                  value={delivery}
                  onChange={(e) => setDelivery(e.target.value as JobDelivery)}
                >
                  <option value="inbox_on_output">Inbox on Output</option>
                  <option value="inbox_always">Inbox Always</option>
                  <option value="channel_push">Inbox + Channel Push</option>
                  <option value="digest">Digest (collect quietly)</option>
                  <option value="silent">Silent (Log Only)</option>
                </NativeSelect>
              </div>
            </div>

            {/* Trigger Kind + Spec + Timezone */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="space-y-1">
                <label className="text-xs font-medium">Trigger</label>
                <NativeSelect
                  value={kind}
                  onChange={(e) => {
                    const next = e.target.value as JobKind;
                    // Swap an untouched example spec for the new trigger's example; a
                    // one-shot starts empty so "1800" or a cron line is never sent as `at`.
                    const untouched =
                      !spec.trim() ||
                      spec === "1800" ||
                      KIND_EXAMPLES.some((k) => specPlaceholder(k) === spec);
                    if (untouched) setSpec(EMPTY_SPEC_KINDS.includes(next) ? "" : specPlaceholder(next));
                    if (isWatchKind(next) && !WATCH_ACTIONS.includes(actionKind)) setActionKind("bot_prompt");
                    setKind(next);
                  }}
                >
                  <option value="cron">Cron</option>
                  <option value="every">Interval (sec)</option>
                  <option value="heartbeat">Heartbeat</option>
                  <option value="webhook">Webhook</option>
                  <option value="file_watch">File Watch</option>
                  <option value="at">One-Shot</option>
                  <option value="feed_watch">Feed Watch (RSS/Atom)</option>
                  <option value="calendar_watch">Calendar Watch (ICS)</option>
                </NativeSelect>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Spec</label>
                <Input
                  required
                  value={spec}
                  onChange={(e) => setSpec(e.target.value)}
                  className="font-mono"
                  placeholder={specPlaceholder(kind)}
                />
                {kind === "at" && (
                  <p className="text-[11px] text-muted-foreground">{AT_SPEC_HELP}</p>
                )}
                {WATCH_SPEC_HELP[kind] && (
                  <p className="text-[11px] text-muted-foreground">{WATCH_SPEC_HELP[kind]}</p>
                )}
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Clock</label>
                <div
                  title={timezone.trim() ? `Overridden by time zone ${timezone.trim()}` : undefined}
                  className={`grid h-8 grid-cols-2 rounded-md border border-border bg-secondary/50 p-0.5 ${
                    timezone.trim() ? "opacity-50" : ""
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => setUseLocalTz(true)}
                    className={`rounded-xs text-[11px] font-medium transition-colors cursor-pointer ${
                      useLocalTz
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground"
                    }`}
                  >
                    Local Timezone
                  </button>
                  <button
                    type="button"
                    onClick={() => setUseLocalTz(false)}
                    className={`rounded-xs text-[11px] font-medium transition-colors cursor-pointer ${
                      !useLocalTz
                        ? "bg-background text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground"
                    }`}
                  >
                    UTC
                  </button>
                </div>
              </div>
            </div>

            {/* Deliver To + Time Zone */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="space-y-1 sm:col-span-2">
                <label className="text-xs font-medium" htmlFor="job-deliver-to">
                  Deliver to
                </label>
                <Input
                  id="job-deliver-to"
                  value={deliverTo}
                  onChange={(e) => setDeliverTo(e.target.value)}
                  className="font-mono text-xs"
                  placeholder={DELIVER_TO_PLACEHOLDER}
                />
                <p className="text-[11px] text-muted-foreground">
                  Comma-separated: {DELIVER_TO_HELP}. Blank = Inbox.
                </p>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium" htmlFor="job-timezone">
                  Time zone
                </label>
                <Input
                  id="job-timezone"
                  value={timezone}
                  onChange={(e) => setTimezone(e.target.value)}
                  className="font-mono text-xs"
                  placeholder="Europe/Berlin"
                />
                <p className="text-[11px] text-muted-foreground">
                  IANA name. Blank = {useLocalTz ? "host local time" : "UTC"}.
                </p>
              </div>
            </div>

            {/* Dynamic Action-Specific Fields */}
            {actionKind === "bot_prompt" && (
              <div className="space-y-3 rounded-lg border border-border bg-muted/20 p-3">
                <div className="space-y-1">
                  <label className="text-xs font-medium">Target</label>
                  <NativeSelect
                    value={target}
                    onChange={(e) => setTarget(e.target.value as JobTarget)}
                  >
                    <option value="thread">Fresh Thread</option>
                    <option value="main">Main Chat</option>
                  </NativeSelect>
                </div>
                <div className="space-y-1">
                  <label className="text-xs font-medium">Prompt</label>
                  <Textarea
                    required
                    rows={3}
                    value={prompt}
                    onChange={(e) => setPrompt(e.target.value)}
                    placeholder="Inspect CI failures and summarize root cause."
                  />
                </div>
              </div>
            )}

            {actionKind === "reminder" && (
              <div className="space-y-1 rounded-lg border border-border bg-muted/20 p-3">
                <label className="text-xs font-medium" htmlFor="job-reminder-text">
                  Reminder text
                </label>
                <Textarea
                  id="job-reminder-text"
                  required
                  rows={3}
                  value={prompt}
                  onChange={(e) => setPrompt(e.target.value)}
                  placeholder="Call the bank about the transfer."
                />
                <p className="text-[11px] text-muted-foreground">
                  Sent as-is to the delivery targets. No LLM call.
                </p>
              </div>
            )}

            {actionKind === "digest" && (
              <div className="space-y-3 rounded-lg border border-border bg-muted/20 p-3">
                <div className="flex items-center justify-between gap-3">
                  <div className="space-y-0.5">
                    <div className="text-xs font-medium text-foreground">
                      Let the bot summarize
                    </div>
                    <div className="text-[11px] text-muted-foreground">
                      Off: a plain list of new unread Inbox items since the previous digest (no
                      LLM call). On: the bot writes a short summary.
                    </div>
                  </div>
                  <Switch
                    checked={digestSummarize}
                    onCheckedChange={setDigestSummarize}
                    aria-label="Let the bot summarize"
                  />
                </div>
                {digestSummarize && (
                  <div className="space-y-1">
                    <label className="text-xs font-medium" htmlFor="job-digest-instructions">
                      Extra instructions (optional)
                    </label>
                    <Textarea
                      id="job-digest-instructions"
                      rows={2}
                      value={prompt}
                      onChange={(e) => setPrompt(e.target.value)}
                      placeholder="Group by project and lead with anything urgent."
                    />
                  </div>
                )}
              </div>
            )}

            {actionKind === "memory_review" && (
              <div className="rounded-lg border border-border bg-muted/20 px-3 py-2.5 text-xs text-muted-foreground">
                Scans this bot's and shared memory for contradicting, low-confidence and stale facts
                and posts a checklist to the Inbox (no LLM call). Nothing is changed automatically.
              </div>
            )}

            {actionKind === "evolve_layer_a" && (
              <div className="rounded-lg border border-border bg-muted/20 px-3 py-2.5 text-xs text-muted-foreground">
                Runs deterministic friction mining for the selected bot and invokes a single
                read-only ACE/GEPA reflection turn only when open friction episodes exist (0 tokens
                when clean).
              </div>
            )}

            {actionKind === "evolve_layer_b" && (
              <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
                <div className="space-y-1">
                  <label className="text-xs font-medium">Evolution Campaign</label>
                  {evolutionCampaigns.length > 0 ? (
                    <NativeSelect
                      value={campaignId}
                      onChange={(e) => setCampaignId(e.target.value)}
                    >
                      <option value="">Select campaign…</option>
                      {campaignId && !evolutionCampaigns.some((c) => c.id === campaignId) && (
                        <option value={campaignId}>{campaignId}</option>
                      )}
                      {evolutionCampaigns.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.name} (gen {c.current_generation}/{c.max_generations})
                        </option>
                      ))}
                    </NativeSelect>
                  ) : (
                    <Input
                      required
                      value={campaignId}
                      onChange={(e) => setCampaignId(e.target.value)}
                      className="font-mono text-xs"
                      placeholder="Campaign UUID (create one in /evolve first)"
                    />
                  )}
                </div>
              </div>
            )}

            {actionKind === "backup" && (
              <div className="grid grid-cols-1 gap-3 rounded-lg border border-border bg-muted/20 p-3 sm:grid-cols-3">
                <div className="space-y-1 sm:col-span-2">
                  <label className="text-xs font-medium">
                    Backup Directory (optional, defaults to data_dir/backups)
                  </label>
                  <Input
                    value={backupDestDir}
                    onChange={(e) => setBackupDestDir(e.target.value)}
                    className="font-mono text-xs"
                    placeholder="/path/to/backups"
                  />
                </div>
                <div className="space-y-1">
                  <label className="text-xs font-medium">Keep Last</label>
                  <Input
                    type="number"
                    min={1}
                    max={365}
                    value={backupKeepLast}
                    onChange={(e) => setBackupKeepLast(e.target.value)}
                    className="font-mono text-xs"
                    placeholder="7"
                  />
                </div>
              </div>
            )}

            {actionKind === "playbook_queue" && (
              <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
                <div className="space-y-1">
                  <label className="text-xs font-medium">Playbook</label>
                  {playbooks.length > 0 ? (
                    <NativeSelect
                      value={playbookSlug}
                      onChange={(e) => setPlaybookSlug(e.target.value)}
                    >
                      <option value="">Select playbook…</option>
                      {playbookSlug && !playbooks.some((p) => p.slug === playbookSlug) && (
                        <option value={playbookSlug}>{playbookSlug}</option>
                      )}
                      {playbooks.map((p) => (
                        <option key={p.slug} value={p.slug}>
                          {p.slug} ({p.queue_pending} queued)
                        </option>
                      ))}
                    </NativeSelect>
                  ) : (
                    <Input
                      required
                      value={playbookSlug}
                      onChange={(e) => setPlaybookSlug(e.target.value)}
                      className="font-mono text-xs"
                      placeholder="playbook-slug"
                    />
                  )}
                </div>
              </div>
            )}

            {actionKind === "epic_report" && (
              <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
                <div className="space-y-1">
                  <label className="text-xs font-medium" htmlFor="job-epic-report-board">
                    Kanban Board (optional, blank = all boards)
                  </label>
                  <Input
                    id="job-epic-report-board"
                    list="job-epic-report-boards"
                    value={epicReportBoard}
                    onChange={(e) => setEpicReportBoard(e.target.value)}
                    className="font-mono text-xs"
                    placeholder="all boards"
                  />
                  <datalist id="job-epic-report-boards">
                    {kanbanBoards.map((b) => (
                      <option key={b} value={b} />
                    ))}
                  </datalist>
                </div>
                <p className="text-xs text-muted-foreground">
                  Builds a digest of pull requests, CI state, blockers and decisions needed, and
                  delivers it to the Inbox, push notifications and channels (0 LLM tokens).
                </p>
              </div>
            )}

            {/* Guardrails: Active Hours, Quota Guard, Pre-Check, Idle-Only */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="space-y-1">
                <label className="text-xs font-medium">
                  Active Hours ({timezone.trim() || (useLocalTz ? "Local" : "UTC")})
                </label>
                <Input
                  value={activeHours}
                  onChange={(e) => setActiveHours(e.target.value)}
                  className="font-mono text-xs"
                  placeholder="08:00-20:00"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Quota Policy</label>
                <NativeSelect
                  value={quotaPolicy}
                  onChange={(e) => setQuotaPolicy(e.target.value as QuotaPolicy)}
                >
                  <option value="skip_when_high">Skip when high</option>
                  <option value="run">Always run</option>
                </NativeSelect>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Pre-Check Cmd</label>
                <Input
                  value={preCheck}
                  onChange={(e) => setPreCheck(e.target.value)}
                  className="font-mono text-xs"
                  placeholder="git status --porcelain"
                />
              </div>
            </div>

            <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-secondary/25 px-3 py-2">
              <div className="space-y-0.5">
                <div className="text-xs font-medium text-foreground">Idle-Only Guard</div>
                <div className="text-[11px] text-muted-foreground">
                  Skip this run if the target bot already has an active turn running.
                </div>
              </div>
              <Switch
                checked={idleOnly}
                onCheckedChange={setIdleOnly}
                aria-label="Idle-only guard"
              />
            </div>

            {formError && (
              <p
                role="alert"
                className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
              >
                {formError}
              </p>
            )}

            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                onClick={() => {
                  setFormOpen(false);
                  setEditingJob(null);
                  setFormError(null);
                }}
              >
                Cancel
              </Button>
              <Button type="submit" variant="default" disabled={submitting}>
                {submitting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {editingJob ? "Save Routine" : "Create Routine"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}

/** Default job name for a reminder (mirrors the CLI): `remind: <first 40 chars>`. */
function reminderJobName(text: string): string {
  const flat = text.split(/\s+/).filter(Boolean).join(" ");
  const chars = Array.from(flat);
  if (chars.length === 0) return "reminder";
  return `remind: ${chars.slice(0, 40).join("")}${chars.length > 40 ? "…" : ""}`;
}

/** Quick "Remind me" dialog: a one-shot `at` job with a fixed-text `reminder` action. */
/** The browser's IANA time zone (e.g. "Europe/Berlin"), or "" when unavailable. */
function browserTimeZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  } catch {
    return "";
  }
}

export function RemindDialog() {
  const { remindDraft, closeRemind, bots, jobs, submitJob } = useHespa();
  const open = remindDraft !== null;

  const [when, setWhen] = useState("");
  const [text, setText] = useState("");
  const [deliverTo, setDeliverTo] = useState("");
  const [timezone, setTimezone] = useState("");
  const [botId, setBotId] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [created, setCreated] = useState<Job | null>(null);

  // Reset the form each time the dialog opens (with an optional prefill).
  useEffect(() => {
    if (!remindDraft) return;
    setWhen(remindDraft.when);
    setText(remindDraft.text);
    setDeliverTo("");
    setTimezone(browserTimeZone());
    setError(null);
    setSubmitting(false);
    setCreated(null);
    // Only re-run when the dialog (re)opens, not on bot list updates.
  }, [remindDraft]);

  useEffect(() => {
    if (open && (!botId || !bots.some((b) => b.id === botId))) {
      setBotId(bots[0]?.id || "");
    }
  }, [open, botId, bots]);

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    setError(null);
    const cleanWhen = when.trim();
    const cleanText = text.trim();
    if (!cleanWhen) {
      setError("When is required");
      return;
    }
    if (!cleanText) {
      setError("Text is required");
      return;
    }
    const parsed = parseDeliverTo(deliverTo);
    if (parsed.error) {
      setError(parsed.error);
      return;
    }
    const chosenBot = botId || bots[0]?.id;
    if (!chosenBot) {
      setError("Create a bot first before scheduling a reminder");
      return;
    }
    const name = reminderJobName(cleanText);
    const spec: CreateJobSpec = {
      bot_id: chosenBot,
      name,
      kind: "at",
      spec: cleanWhen,
      prompt: cleanText,
      target: "thread",
      idle_only: false,
      quota_policy: "run",
      action: { kind: "reminder" },
      delivery: "inbox_on_output",
      use_local_tz: true,
      timezone: timezone.trim() || null,
      deliver_to: parsed.targets,
    };
    const knownIds = new Set(jobs.map((j) => j.id));
    setSubmitting(true);
    submitJob(
      { type: "create_job", spec },
      (j) => !knownIds.has(j.id) && j.bot_id === chosenBot && j.name === name
    )
      .then((job) => setCreated(job))
      .catch((err: unknown) => setError(errorText(err)))
      .finally(() => setSubmitting(false));
  };

  const resetForAnother = () => {
    setWhen("");
    setText("");
    setError(null);
    setCreated(null);
  };

  return (
    <Dialog open={open} onOpenChange={(v) => !v && closeRemind()}>
      <DialogContent className="max-w-md">
        <DialogHeader>
          <DialogTitle>Remind Me</DialogTitle>
          <DialogDescription>
            A one-shot reminder that sends your text as-is. No LLM call.
          </DialogDescription>
        </DialogHeader>

        {created ? (
          <div className="space-y-4">
            <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
              <div className="flex items-center gap-2 text-xs font-medium text-foreground">
                <Bell className="h-3.5 w-3.5 text-muted-foreground" />
                Reminder scheduled
              </div>
              <p className="text-xs text-muted-foreground whitespace-pre-wrap">{created.prompt}</p>
              <div className="space-y-0.5 font-mono text-[11px] text-muted-foreground">
                <div>
                  next:{" "}
                  <span className="text-foreground">
                    {formatLongDateTime(created.next_run_at) || "not scheduled"}
                  </span>
                  {formatFromNow(created.next_run_at) && (
                    <span> · {formatFromNow(created.next_run_at)}</span>
                  )}
                </div>
                <div>to: {deliverToLabel(created)}</div>
              </div>
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={resetForAnother}>
                Add Another
              </Button>
              <Button type="button" variant="default" onClick={closeRemind}>
                Done
              </Button>
            </DialogFooter>
          </div>
        ) : (
          <form onSubmit={handleSubmit} className="space-y-3">
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="remind-when">
                When
              </label>
              <Input
                id="remind-when"
                autoFocus
                required
                value={when}
                onChange={(e) => setWhen(e.target.value)}
                className="font-mono"
                placeholder="+2h"
              />
              <p className="text-[11px] text-muted-foreground">{AT_SPEC_HELP}</p>
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="remind-text">
                Text
              </label>
              <Textarea
                id="remind-text"
                required
                rows={3}
                value={text}
                onChange={(e) => setText(e.target.value)}
                placeholder="Stretch and refill water."
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="remind-deliver-to">
                Deliver to (optional)
              </label>
              <Input
                id="remind-deliver-to"
                value={deliverTo}
                onChange={(e) => setDeliverTo(e.target.value)}
                className="font-mono text-xs"
                placeholder={DELIVER_TO_PLACEHOLDER}
              />
              <p className="text-[11px] text-muted-foreground">
                Comma-separated: {DELIVER_TO_HELP}. Blank = Inbox.
              </p>
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium" htmlFor="remind-timezone">
                  Time zone
                </label>
                <Input
                  id="remind-timezone"
                  value={timezone}
                  onChange={(e) => setTimezone(e.target.value)}
                  className="font-mono text-xs"
                  placeholder="Europe/Berlin"
                />
                <p className="text-[11px] text-muted-foreground">
                  IANA name. Blank = host local time.
                </p>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium" htmlFor="remind-bot">
                  Bot
                </label>
                <NativeSelect
                  id="remind-bot"
                  value={botId}
                  onChange={(e) => setBotId(e.target.value)}
                >
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
            </div>

            {error && (
              <p
                role="alert"
                className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
              >
                {error}
              </p>
            )}

            <DialogFooter>
              <Button type="button" variant="outline" onClick={closeRemind}>
                Cancel
              </Button>
              <Button type="submit" variant="default" disabled={submitting}>
                {submitting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                Schedule Reminder
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}

const ALL_HOOK_EVENTS: HookEvent[] = [
  "turn_start",
  "turn_end",
  "tool_pre",
  "tool_post",
  "memory_write",
  "kanban_done",
  "goal_achieved",
];

export function HooksView() {
  const { hooks, hookTestResults, sendFrame, confirmAction, showToast, loadedLists } = useHespa();
  const [createOpen, setCreateOpen] = useState(false);
  const [name, setName] = useState("");
  const [actionKind, setActionKind] = useState<"shell" | "webhook">("shell");
  const [command, setCommand] = useState("");
  const [url, setUrl] = useState("");
  const [secretEnv, setSecretEnv] = useState("");
  const [timeoutSecs, setTimeoutSecs] = useState("15");
  const [failOpen, setFailOpen] = useState(false);
  const [events, setEvents] = useState<HookEvent[]>(["goal_achieved"]);

  const toggleEvent = (ev: HookEvent) => {
    setEvents((prev) => (prev.includes(ev) ? prev.filter((x) => x !== ev) : [...prev, ev]));
  };

  const handleCreate = (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim() || events.length === 0) return;
    const timeout = Math.max(1, Number(timeoutSecs) || 15);
    const hook = {
      id: uuidv4(),
      name: name.trim(),
      enabled: true,
      events,
      action:
        actionKind === "shell"
          ? {
              kind: "shell" as const,
              command: command.trim(),
              timeout_secs: timeout,
              fail_open: failOpen,
            }
          : {
              kind: "webhook" as const,
              url: url.trim(),
              secret_env: secretEnv.trim() || null,
              timeout_secs: timeout,
            },
    };
    sendFrame({ type: "upsert_hook", hook });
    setName("");
    setCommand("");
    setUrl("");
    setSecretEnv("");
    setFailOpen(false);
    setCreateOpen(false);
    showToast("Event hook saved", true);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-3 sm:px-6">
        <span className="font-mono text-xs text-muted-foreground tabular-nums">
          {hooks.length} configured hooks
        </span>
        <div className="flex items-center gap-2">
          <Button variant="outline" size="sm" onClick={() => sendFrame({ type: "list_hooks" })}>
            <RefreshCw className="h-3.5 w-3.5" />
            Refresh
          </Button>
          <Button variant="default" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="h-3.5 w-3.5" />
            New Hook
          </Button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6">
        <div className="mx-auto max-w-4xl space-y-2.5">
          {!loadedLists.has("hooks") ? (
            <LoadingState label="Loading hooks…" />
          ) : hooks.length === 0 ? (
            <EmptyState
              icon={Webhook}
              title="No hooks yet"
              hint="Run a shell command or call a signed outbound webhook when a turn starts or ends, a tool runs, a memory is written or a Kanban task is done."
              action={
                <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
                  <Plus className="h-3.5 w-3.5" />
                  New Hook
                </Button>
              }
            />
          ) : (
            hooks.map((h) => {
              const testRes = hookTestResults[h.id];
              return (
                <div
                  key={h.id}
                  className="rounded-xl border border-border bg-card p-4 space-y-2.5"
                >
                  <div className="flex items-center justify-between gap-3">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-sm font-semibold text-foreground">{h.name}</span>
                      <Badge variant={h.action.kind === "shell" ? "warning" : "info"}>
                        {h.action.kind}
                      </Badge>
                      {h.action.kind === "shell" && h.action.fail_open && (
                        <Badge
                          variant="outline"
                          title="tool_pre: a failing hook lets the tool call continue"
                        >
                          fail-open
                        </Badge>
                      )}
                      {h.events.map((ev) => (
                        <Badge key={ev} variant="outline">
                          {ev}
                        </Badge>
                      ))}
                    </div>
                    <div className="flex items-center gap-2">
                      <Button
                        variant="outline"
                        size="xs"
                        onClick={() => sendFrame({ type: "test_hook", id: h.id })}
                      >
                        <Play className="h-3 w-3" />
                        Test
                      </Button>
                      <Switch
                        checked={h.enabled}
                        onCheckedChange={(checked) =>
                          sendFrame({ type: "upsert_hook", hook: { ...h, enabled: checked } })
                        }
                      />
                      <Button
                        variant="ghost"
                        size="icon"
                        className="hover:text-destructive"
                        onClick={() =>
                          confirmAction({
                            title: `Delete Hook "${h.name}"`,
                            description: `Permanently remove event hook "${h.name}"?`,
                            confirmLabel: "Delete Hook",
                            destructive: true,
                            onConfirm: () => sendFrame({ type: "delete_hook", id: h.id }),
                          })
                        }
                        aria-label="Delete hook"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  </div>
                  <div className="rounded-md border border-border bg-background px-2.5 py-1.5 font-mono text-xs text-muted-foreground">
                    {h.action.kind === "shell"
                      ? h.action.command
                      : `${h.action.url}${h.action.secret_env ? ` (HMAC env: ${h.action.secret_env})` : ""}`}
                  </div>
                  {testRes && (
                    <div
                      className={`rounded-md border px-2.5 py-1.5 font-mono text-xs ${
                        testRes.ok
                          ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-600 dark:text-emerald-400"
                          : "border-destructive/30 bg-destructive/10 text-destructive"
                      }`}
                    >
                      {testRes.detail}
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      </div>

      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New Event Hook</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleCreate} className="space-y-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium">Name</label>
                <Input
                  required
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="tool-guard"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Type</label>
                <NativeSelect
                  value={actionKind}
                  onChange={(e) => setActionKind(e.target.value as "shell" | "webhook")}
                >
                  <option value="shell">Local Shell Command</option>
                  <option value="webhook">Signed Outbound Webhook (HMAC-SHA256)</option>
                </NativeSelect>
              </div>
            </div>
            <div className="space-y-1.5">
              <label className="text-xs font-medium">Trigger Events</label>
              <div className="flex flex-wrap gap-1.5">
                {ALL_HOOK_EVENTS.map((ev) => {
                  const active = events.includes(ev);
                  return (
                    <button
                      key={ev}
                      type="button"
                      onClick={() => toggleEvent(ev)}
                      className={`rounded-md border px-2 py-1 font-mono text-[11px] cursor-pointer transition-colors ${
                        active
                          ? "border-primary bg-primary text-primary-foreground"
                          : "border-border bg-secondary text-muted-foreground hover:text-foreground"
                      }`}
                    >
                      {ev}
                    </button>
                  );
                })}
              </div>
            </div>
            {actionKind === "shell" ? (
              <div className="space-y-1">
                <label className="text-xs font-medium">Shell Command</label>
                <Input
                  required
                  value={command}
                  onChange={(e) => setCommand(e.target.value)}
                  className="font-mono"
                  placeholder="./scripts/tool-guard.sh"
                />
                <p className="text-[11px] text-muted-foreground">
                  tool_pre: <code>exit 2</code> or <code>{'{"decision":"deny","reason":"…"}'}</code>{" "}
                  blocks the call in every permission mode; <code>allow</code>, <code>ask</code>{" "}
                  and <code>additional_context</code> are supported too.
                </p>
                <label className="flex items-center gap-2 pt-1 text-xs">
                  <Switch checked={failOpen} onCheckedChange={setFailOpen} />
                  Let the tool call continue when this hook fails (fail-open; default: deny)
                </label>
              </div>
            ) : (
              <>
                <div className="space-y-1">
                  <label className="text-xs font-medium">Webhook URL</label>
                  <Input
                    required
                    value={url}
                    onChange={(e) => setUrl(e.target.value)}
                    className="font-mono"
                    placeholder="https://hooks.example.com/hespa"
                  />
                </div>
                <div className="space-y-1">
                  <label className="text-xs font-medium">HMAC Secret Env Var (optional)</label>
                  <Input
                    value={secretEnv}
                    onChange={(e) => setSecretEnv(e.target.value)}
                    className="font-mono"
                    placeholder="HESPA_WEBHOOK_SECRET"
                  />
                </div>
              </>
            )}
            <div className="space-y-1">
              <label className="text-xs font-medium">Timeout (seconds)</label>
              <Input
                type="number"
                min={1}
                max={120}
                value={timeoutSecs}
                onChange={(e) => setTimeoutSecs(e.target.value)}
                className="w-28 font-mono"
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                Save Hook
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
