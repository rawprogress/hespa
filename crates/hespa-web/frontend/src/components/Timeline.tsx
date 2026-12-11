import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  AlertCircle,
  ArrowDown,
  ArrowUp,
  Bot as BotIcon,
  Brain,
  Check,
  CheckCircle2,
  ChevronRight,
  Circle,
  Copy,
  Send,
  Download,
  GitBranch,
  Hash,
  Info,
  Kanban,
  ListChecks,
  Loader2,
  Pencil,
  Plus,
  Repeat,
  RotateCcw,
  Search,
  Sparkles,
  Target,
  X,
  XCircle,
} from "lucide-react";
import { ToolDiffs } from "@/components/DiffBlock";
import { Collapsible } from "@/components/motion/Collapsible";
import { diffStats, toolFileDiffs } from "@/lib/diff";
import { lastUserSeq } from "@/lib/messageActions";
import { HespaMark } from "@/components/HespaMark";
import { BotAvatar } from "@/components/BotAvatar";
import { PromptStack } from "@/components/PromptCards";
import { TaskStatusIcon, statusTextClass, useNowTicker } from "@/components/BackgroundTasks";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  copyToClipboard,
  engineDisplayName,
  contextCompactedLabel,
  fileKindBadge,
  formatBytes,
  formatDuration,
  formatTime,
  formatTokens,
  handleMarkdownCopyClick,
  summarizeToolInput,
} from "@/lib/format";
import { renderMarkdown } from "@/lib/markdown";
import { useBackgroundTasks, useHespa, useStreaming } from "@/lib/store";
import {
  agentInputFields,
  formatTaskDuration,
  isAgentToolItem,
  plainLine,
  taskStatusTone,
  taskTypeLabel,
  type TaskStatusTone,
} from "@/lib/tasks";
import type {
  Attachment,
  BtwState,
  DeliverableFile,
  EngineAvailability,
  SubagentStep,
  TaskListItem,
  TaskTimelineItem,
  TimelineItem,
  ToolImageRef,
  ToolTimelineItem,
  TurnUsage,
} from "@/lib/types";
import { cn } from "@/lib/utils";
import { prefersReducedMotion, usePresence } from "@/lib/motion";
import { pickJumpTarget } from "@/lib/router";
import { jumpHistoryLoad } from "@/lib/history";
import { attachmentUrl, baseName, deliverableUrl } from "@/lib/timelineImages";

const ToolCard = React.memo(function ToolCard({ item }: { item: ToolTimelineItem }) {
  const [open, setOpen] = useState(false);
  const hasResult = item.result !== null;
  const summary = summarizeToolInput(item.tool_name, item.input);
  const diffs = useMemo(
    () => toolFileDiffs(item.tool_name, item.input, item.result),
    [item.tool_name, item.input, item.result]
  );
  const stats = useMemo(() => (diffs.length ? diffStats(diffs) : null), [diffs]);
  // A call that finishes while on screen morphs its icon (check draws, error shakes);
  // calls loaded from history just show their state.
  const settled = useSettled(hasResult);

  return (
    <div
      className={cn(
        "rounded-lg border transition-colors duration-150",
        open
          ? "border-border bg-card shadow-xs"
          : item.is_error
            ? "border-destructive/25 bg-danger-soft"
            : "border-transparent"
      )}
    >
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        className={cn(
          "group/tool flex min-h-9 w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-sm cursor-pointer transition-colors duration-100 sm:min-h-8",
          !open && "hover:bg-accent"
        )}
      >
        {!hasResult ? (
          <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-signal" />
        ) : item.is_error ? (
          <X className={cn("h-3.5 w-3.5 shrink-0 text-destructive", settled && "hespa-shake")} />
        ) : (
          <Check className={cn("h-3.5 w-3.5 shrink-0 text-subtle-foreground", settled && "hespa-draw")} />
        )}
        <span className="shrink-0 font-medium text-foreground">{item.tool_name}</span>
        {summary && (
          <span className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground">
            {summary}
          </span>
        )}
        {stats && (
          <span className="ml-auto shrink-0 font-mono text-2xs tabular-nums" data-testid="tool-diff-stat">
            <span className="text-success">+{stats.add}</span>{" "}
            <span className="text-destructive">-{stats.del}</span>
          </span>
        )}
        <ChevronRight
          className={cn(
            "h-3.5 w-3.5 shrink-0 text-subtle-foreground transition-[transform,opacity] duration-150",
            !summary && !stats && "ml-auto",
            open ? "rotate-90" : "opacity-0 group-hover/tool:opacity-100 group-focus-visible/tool:opacity-100 max-lg:opacity-100"
          )}
        />
      </button>
      {item.images?.length ? (
        <div className="px-2.5 pb-2 pl-8">
          <ToolImageStrip images={item.images} />
        </div>
      ) : null}

      <Collapsible open={open} innerClassName="space-y-3 border-t border-border p-3">
          {diffs.length > 0 ? (
            <ToolDiffs diffs={diffs} />
          ) : item.input != null ? (
            <div className="space-y-1">
              <div className="text-2xs font-medium text-subtle-foreground">Input</div>
              <pre className="max-h-64 overflow-auto rounded-md border border-border bg-[var(--code-bg)] p-2.5 font-mono text-xs text-muted-foreground">
                {typeof item.input === "string" ? item.input : JSON.stringify(item.input, null, 2)}
              </pre>
            </div>
          ) : null}

          {hasResult && (
            <div className="space-y-1">
              <div className="text-2xs font-medium text-subtle-foreground">
                {item.is_error ? "Error" : "Output"}
              </div>
              <pre
                className={cn(
                  "max-h-72 overflow-auto rounded-md border border-border bg-[var(--code-bg)] p-2.5 font-mono text-xs whitespace-pre-wrap break-words",
                  item.is_error ? "text-destructive" : "text-foreground/90"
                )}
              >
                {item.result || "(empty)"}
              </pre>
            </div>
          )}
      </Collapsible>
    </div>
  );
});

/** True once `done` flips from false to true while mounted (not when mounted done). */
function useSettled(done: boolean): boolean {
  const [startedPending] = useState(!done);
  return startedPending && done;
}

const ThoughtCard = React.memo(function ThoughtCard({
  text,
  durationMs,
  streaming,
}: {
  text: string;
  durationMs?: number | null;
  streaming?: boolean;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        className="inline-flex min-h-8 items-center gap-1.5 rounded-md px-2.5 text-left text-sm text-subtle-foreground transition-colors duration-100 hover:bg-accent hover:text-muted-foreground cursor-pointer sm:min-h-7"
      >
        <Brain aria-hidden className={cn("h-3.5 w-3.5", streaming && "hespa-live-dot text-signal")} />
        <span className={cn(streaming && "hespa-text-shimmer")}>
          {streaming ? "Thinking…" : durationMs ? `Thought for ${formatDuration(durationMs)}` : "Thought"}
        </span>
        <ChevronRight
          aria-hidden
          className={cn("h-3 w-3 transition-transform duration-150", open && "rotate-90")}
        />
      </button>
      <Collapsible open={open}>
        <div className="ml-4 mt-1 border-l-2 border-border py-0.5 pl-4 text-sm leading-relaxed whitespace-pre-wrap text-muted-foreground">
          {text}
        </div>
      </Collapsible>
    </div>
  );
});

function summarizeStep(step: SubagentStep): string {
  if (step.kind === "tool") {
    const summary = summarizeToolInput(step.tool_name, step.input);
    return summary ? `${step.tool_name} ${summary}` : step.tool_name;
  }
  if (step.kind === "thinking") return "Thinking";
  return plainLine(step.text);
}

function SubagentStepView({ step }: { step: SubagentStep }) {
  if (step.kind === "thinking") {
    return <ThoughtCard text={step.text} durationMs={step.duration_ms} />;
  }
  if (step.kind === "assistant") {
    return (
      <div className="text-sm">
        <AssistantMessage text={step.text} />
      </div>
    );
  }
  return <ToolCard item={step} />;
}

/**
 * Card for a Claude Code subagent (`Agent` / `Task` tool call). Its steps arrive as
 * `subagent_activity` events and stay collapsed until the card is expanded.
 */
const AgentCard = React.memo(function AgentCard({ item }: { item: ToolTimelineItem }) {
  const [open, setOpen] = useState(false);
  const { tasks } = useBackgroundTasks();
  const task = item.task ?? null;
  const finished = task?.finished ?? null;
  const live =
    tasks.running.find((t) =>
      task ? t.task_id === task.task_id : t.tool_use_id === item.tool_use_id
    ) ?? null;
  const input = agentInputFields(item.input);
  const description = task?.description || input.description;
  const subagentType = task?.subagent_type ?? input.subagentType;
  const backgrounded = Boolean(task?.is_backgrounded);
  const steps = item.steps ?? [];

  let tone: TaskStatusTone | "unknown";
  let statusLabel: string;
  if (finished) {
    tone = taskStatusTone(finished.status);
    statusLabel = finished.status;
  } else if (live?.confirmed) {
    tone = "running";
    statusLabel = "running";
  } else if (item.is_error) {
    tone = "error";
    statusLabel = "failed";
  } else if (!backgrounded) {
    tone = item.result === null ? "running" : "success";
    statusLabel = item.result === null ? "running" : "completed";
  } else {
    tone = "unknown";
    statusLabel = "status unknown";
  }

  const isRunning = tone === "running";
  const now = useNowTicker(isRunning);
  const startedAt = live?.started_at_ms ?? task?.started_at_ms ?? null;
  const durationMs = finished
    ? (finished.usage.duration_ms ??
      (startedAt != null && finished.finished_at_ms != null
        ? finished.finished_at_ms - startedAt
        : null))
    : isRunning && startedAt != null
      ? now - startedAt
      : (live?.usage?.duration_ms ?? null);
  const tokens = finished?.usage.total_tokens ?? live?.usage?.total_tokens ?? null;
  const toolUses = finished?.usage.tool_uses ?? live?.usage?.tool_uses ?? null;

  const meta: string[] = [];
  const dur = formatTaskDuration(durationMs);
  if (dur) meta.push(dur);
  if (tokens) meta.push(`${formatTokens(tokens)} tok`);

  const lastStep = steps.length ? summarizeStep(steps[steps.length - 1]) : "";
  const collapsedLine = steps.length
    ? `${steps.length} ${steps.length === 1 ? "step" : "steps"}${lastStep ? ` · ${lastStep}` : ""}`
    : isRunning
      ? live?.activity || "Starting…"
      : "";
  const resultText = finished?.summary || (!backgrounded ? item.result : null) || "";
  const launchNote = backgrounded && item.result ? item.result : "";
  const resultHtml = useMemo(
    () => (open && resultText && tone !== "error" ? renderMarkdown(resultText) : ""),
    [open, resultText, tone]
  );

  return (
    <div
      className={cn(
        "rounded-lg border bg-card shadow-xs transition-colors",
        tone === "error" ? "border-destructive/30" : "border-border"
      )}
    >
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        className="flex w-full flex-col gap-1 rounded-lg px-3 py-2.5 text-left text-sm hover:bg-accent cursor-pointer transition-colors duration-100"
      >
        <span className="flex w-full items-center gap-2">
          <TaskStatusIcon tone={tone} />
          <BotIcon className="h-3.5 w-3.5 shrink-0 text-subtle-foreground" aria-hidden />
          <span className="shrink-0 font-medium text-foreground">{item.tool_name}</span>
          {subagentType && (
            <Badge variant="outline" className="shrink-0">
              {subagentType}
            </Badge>
          )}
          <span className="min-w-0 flex-1 truncate text-muted-foreground">{description}</span>
          {backgrounded && (
            <Badge variant="secondary" className="hidden shrink-0 sm:inline-flex">
              background
            </Badge>
          )}
          <span
            className={cn(
              "shrink-0 text-2xs tabular-nums",
              statusTextClass(tone)
            )}
          >
            {tone === "running" || tone === "success"
              ? meta.join(" · ")
              : [statusLabel, ...meta].join(" · ")}
          </span>
          <ChevronRight
            className={cn(
              "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
              open && "rotate-90"
            )}
            aria-hidden
          />
        </span>
        {!open && collapsedLine && (
          <span className="block truncate pl-[22px] text-xs text-subtle-foreground">
            {collapsedLine}
          </span>
        )}
        <span className="sr-only">Subagent status: {statusLabel}</span>
      </button>
      {item.images?.length ? (
        <div className="border-t border-border px-3 py-2">
          <ToolImageStrip images={item.images} />
        </div>
      ) : null}

      <Collapsible open={open} innerClassName="space-y-3 border-t border-border p-3">
          {input.prompt && (
            <div className="space-y-1">
              <div className="font-mono text-2xs font-medium text-muted-foreground">Prompt</div>
              <pre className="max-h-40 overflow-auto rounded-md border border-border bg-background p-2.5 font-mono text-xs whitespace-pre-wrap break-words text-muted-foreground">
                {input.prompt}
              </pre>
            </div>
          )}

          <div className="space-y-1">
            <div className="flex items-center justify-between font-mono text-2xs font-medium text-muted-foreground">
              <span>
                {steps.length} {steps.length === 1 ? "step" : "steps"}
              </span>
              {toolUses ? (
                <span className="tabular-nums">
                  {toolUses} {toolUses === 1 ? "tool use" : "tool uses"}
                </span>
              ) : null}
            </div>
            {steps.length > 0 ? (
              <div className="space-y-2 border-l border-border pl-3">
                {steps.map((step) => (
                  <SubagentStepView key={step.id} step={step} />
                ))}
              </div>
            ) : (
              <div className="text-xs text-muted-foreground">
                {isRunning ? live?.activity || "Waiting for the first step…" : "No steps recorded."}
              </div>
            )}
            {isRunning && steps.length > 0 && (
              <div className="flex items-center gap-1.5 pl-3 font-mono text-2xs text-muted-foreground">
                <Loader2 className="h-3 w-3 animate-spin text-signal" aria-hidden />
                {live?.activity || (live?.last_tool_name ? `Using ${live.last_tool_name}` : "Working…")}
              </div>
            )}
          </div>

          {launchNote && (
            <div className="font-mono text-2xs text-muted-foreground whitespace-pre-wrap break-words">
              {launchNote}
            </div>
          )}

          {resultText && (
            <div className="space-y-1">
              <div className="font-mono text-2xs font-medium text-muted-foreground">
                {tone === "error" ? "Error" : finished ? "Summary" : "Result"}
              </div>
              {tone === "error" ? (
                <pre className="max-h-72 overflow-auto rounded-md border border-border bg-background p-2.5 font-mono text-xs whitespace-pre-wrap break-words text-destructive">
                  {resultText}
                </pre>
              ) : (
                <div
                  className="hespa-md max-h-72 overflow-auto rounded-md border border-border bg-background px-3 py-2 text-sm"
                  dangerouslySetInnerHTML={{ __html: resultHtml }}
                />
              )}
            </div>
          )}
          {finished?.output_file && (
            <div className="truncate font-mono text-2xs text-muted-foreground" title={finished.output_file}>
              output · {finished.output_file}
            </div>
          )}
      </Collapsible>
    </div>
  );
});

/** Compact muted row for non-agent engine tasks (background shell, Monitor, unknown kinds). */
const TaskRow = React.memo(function TaskRow({ item }: { item: TaskTimelineItem }) {
  const { tasks } = useBackgroundTasks();
  const live = tasks.running.find((t) => t.task_id === item.task_id) ?? null;
  const tone: TaskStatusTone | "unknown" = item.status
    ? taskStatusTone(item.status)
    : live?.confirmed
      ? "running"
      : "unknown";
  const label = taskTypeLabel(item.task_type);
  const verb = item.phase === "finished" ? item.status || "finished" : "started";
  const detail =
    item.phase === "finished" ? plainLine(item.summary) || item.description : item.description;
  const duration =
    item.phase === "finished"
      ? formatTaskDuration(
          item.usage?.duration_ms ??
            (item.started_at_ms != null && item.finished_at_ms != null
              ? item.finished_at_ms - item.started_at_ms
              : null)
        )
      : "";
  const isError = tone === "error" && item.phase === "finished";
  return (
    <div
      className={cn(
        "flex items-center gap-2 px-1 text-xs",
        isError ? "text-destructive" : "text-muted-foreground"
      )}
      title={item.output_file ? `Output: ${item.output_file}` : undefined}
    >
      <TaskStatusIcon tone={tone} />
      <span
        className={cn(
          "shrink-0 font-medium",
          item.phase === "finished" && tone === "warning" && statusTextClass(tone)
        )}
      >
        {label} {verb}
      </span>
      {detail && <span className="min-w-0 flex-1 truncate">· {detail}</span>}
      {duration && (
        <span className="ml-auto shrink-0 font-mono text-2xs tabular-nums">{duration}</span>
      )}
    </div>
  );
});

/** Inline thumbnails for images returned by a tool; click opens the lightbox. */
const ToolImageStrip = React.memo(function ToolImageStrip({ images }: { images: ToolImageRef[] }) {
  const { setLightbox } = useHespa();
  return (
    <div className="flex flex-wrap gap-2">
      {images.map(({ file, width, height }) => {
        const url = deliverableUrl(file.id);
        const dims = width && height ? `${width}×${height}` : formatBytes(file.size_bytes);
        return (
          <button
            key={file.id}
            type="button"
            onClick={() => setLightbox({ src: url, filename: file.filename })}
            className="hespa-press group overflow-hidden rounded-md border border-border bg-muted/40 text-left cursor-pointer transition-colors hover:border-border-strong"
            aria-label={`Open image ${file.filename}`}
          >
            <img
              src={url}
              alt={file.filename}
              loading="lazy"
              className="h-24 max-w-[16rem] object-contain"
            />
            <span className="block px-1.5 py-0.5 font-mono text-2xs tabular-nums text-muted-foreground group-hover:text-foreground">
              {dims}
            </span>
          </button>
        );
      })}
    </div>
  );
});

/** Engine checklist (TodoWrite / TaskCreate / Codex plan) that updates in place per turn. */
/** A task's status icon; a task completed while on screen draws its check. */
function TaskIcon({ status }: { status: TaskListItem["status"] }) {
  const drew = useSettled(status === "completed");
  if (status === "completed")
    return <CheckCircle2 className={cn("mt-[3px] h-3.5 w-3.5 shrink-0 text-success", drew && "hespa-draw")} aria-hidden />;
  if (status === "in_progress")
    return <Loader2 className="mt-[3px] h-3.5 w-3.5 shrink-0 animate-spin text-signal" aria-hidden />;
  return <Circle className="mt-[3px] h-3.5 w-3.5 shrink-0 text-subtle-foreground" aria-hidden />;
}

const TaskListCard = React.memo(function TaskListCard({ items }: { items: TaskListItem[] }) {
  const done = items.filter((i) => i.status === "completed").length;
  return (
    <div className="rounded-lg border border-border bg-card px-3.5 py-3 text-sm shadow-xs">
      <div className="mb-2 flex items-center gap-2">
        <ListChecks className="h-4 w-4 shrink-0 text-subtle-foreground" aria-hidden />
        <span className="font-medium text-foreground">Tasks</span>
        <span className="ml-auto text-xs tabular-nums text-subtle-foreground">
          {done} of {items.length}
        </span>
        <span aria-hidden className="relative h-1 w-14 overflow-hidden rounded-full bg-border">
          <span
            className="absolute inset-0 origin-left rounded-full bg-success transition-transform duration-500 ease-[var(--ease-out)]"
            style={{ transform: `scaleX(${items.length ? done / items.length : 0})` }}
          />
        </span>
      </div>
      <ul className="space-y-1.5">
        {items.map((item, idx) => {
          const label =
            item.status === "in_progress" && item.active_form ? item.active_form : item.content;
          return (
            <li key={idx} className="flex items-start gap-2">
              <TaskIcon status={item.status} />
              <span
                className={cn(
                  "min-w-0 break-words",
                  item.status === "completed" && "text-subtle-foreground line-through decoration-border-strong",
                  item.status === "in_progress" && "font-medium text-foreground",
                  item.status === "pending" && "text-muted-foreground"
                )}
              >
                {label}
              </span>
              <span className="sr-only">({item.status.replace("_", " ")})</span>
            </li>
          );
        })}
      </ul>
    </div>
  );
});

const DeliverablesStrip = React.memo(function DeliverablesStrip({
  files,
}: {
  files: DeliverableFile[];
}) {
  const { setLightbox } = useHespa();
  return (
    <div className="flex flex-wrap gap-2.5">
      {files.map((f) => {
        const url = deliverableUrl(f.id);
        const sizeStr = formatBytes(f.size_bytes);
        if (f.kind === "image") {
          return (
            <div
              key={f.id}
              className="overflow-hidden rounded-lg border border-border bg-card w-44"
            >
              <button
                type="button"
                onClick={() => setLightbox({ src: url, filename: f.filename })}
                className="block w-full bg-muted/40 cursor-pointer"
              >
                <img
                  src={url}
                  alt={f.filename}
                  loading="lazy"
                  className="h-28 w-full object-cover transition-transform duration-300 ease-[var(--ease-out)] hover:scale-[1.03]"
                />
              </button>
              <div className="flex items-center justify-between gap-1 px-2 py-1.5">
                <span className="truncate font-mono text-2xs text-foreground" title={f.filename}>
                  {f.filename}
                </span>
                <a
                  href={url}
                  download={f.filename}
                  className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
                  aria-label={`Download ${f.filename}`}
                >
                  <Download className="h-3 w-3" />
                </a>
              </div>
            </div>
          );
        }
        if (f.kind === "video") {
          return (
            <div
              key={f.id}
              className="overflow-hidden rounded-lg border border-border bg-card w-80 max-w-full"
            >
              <video
                src={url}
                controls
                preload="metadata"
                className="max-h-56 w-full bg-black"
              />
              <div className="flex items-center justify-between gap-2 px-2.5 py-1.5">
                <div className="min-w-0">
                  <div className="truncate font-mono text-2xs text-foreground" title={f.filename}>
                    {f.filename}
                  </div>
                  <div className="font-mono text-2xs text-muted-foreground">
                    {sizeStr || f.mime_type}
                  </div>
                </div>
                <a
                  href={url}
                  download={f.filename}
                  className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
                  aria-label={`Download ${f.filename}`}
                >
                  <Download className="h-3.5 w-3.5" />
                </a>
              </div>
            </div>
          );
        }
        if (f.kind === "audio") {
          return (
            <div
              key={f.id}
              className="flex flex-col gap-2 rounded-lg border border-border bg-card p-2.5 w-80 max-w-full"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-2">
                  <Badge variant="info">audio</Badge>
                  <span className="truncate font-mono text-2xs text-foreground" title={f.filename}>
                    {f.filename}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  {sizeStr && (
                    <span className="font-mono text-2xs text-muted-foreground">{sizeStr}</span>
                  )}
                  <a
                    href={url}
                    download={f.filename}
                    className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
                    aria-label={`Download ${f.filename}`}
                  >
                    <Download className="h-3.5 w-3.5" />
                  </a>
                </div>
              </div>
              <audio src={url} controls preload="metadata" className="h-9 w-full" />
            </div>
          );
        }
        return (
          <a
            key={f.id}
            href={url}
            download={f.filename}
            className="flex items-center gap-2.5 rounded-lg border border-border bg-card px-3 py-2 hover:bg-accent/50 transition-colors"
          >
            <Badge variant="info">{f.kind}</Badge>
            <div className="min-w-0">
              <div className="truncate text-xs font-medium text-foreground max-w-[200px]">
                {f.filename}
              </div>
              <div className="font-mono text-2xs text-muted-foreground">
                {sizeStr || f.mime_type}
              </div>
            </div>
            <Download className="h-3.5 w-3.5 text-muted-foreground" />
          </a>
        );
      })}
    </div>
  );
});

/** What the per-message actions may do in the current view. */
interface MessageActionsCtx {
  /** Fork / rewind need a local session (not a remote host or room). */
  canBranch: boolean;
  lastUserSeq: number | null;
  onEdit: (text: string) => void;
}

const MessageActionsContext = React.createContext<MessageActionsCtx | null>(null);

const MSG_ACTION =
  "hespa-press inline-flex h-8 w-8 items-center justify-center rounded-md text-subtle-foreground hover:bg-accent hover:text-foreground cursor-pointer sm:h-7 sm:w-7 [&_svg]:h-3.5 [&_svg]:w-3.5";

/** Copy · send · fork from here · rewind files to here · edit & resend (last user message).
 * Icon-only (named for assistive tech, titled for mouse users); shown on hover/focus on
 * desktop and always, but quiet, on touch. */
function MessageActionBar({
  text,
  seq,
  role,
  align = "start",
  meta,
}: {
  text: string;
  seq?: number;
  role: "user" | "assistant";
  align?: "start" | "end";
  meta?: React.ReactNode;
}) {
  const [copied, setCopied] = useState(false);
  const { openSendToChannel, forkFromMessage, rewindToMessage } = useHespa();
  const ctx = React.useContext(MessageActionsContext);
  const branch = ctx?.canBranch && seq != null;

  const handleCopy = async () => {
    const ok = await copyToClipboard(text);
    if (ok) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    }
  };

  return (
    <div
      data-testid="message-actions"
      className={cn("-mx-1 flex min-h-8 flex-wrap items-center gap-0.5 sm:min-h-7", align === "end" && "flex-row-reverse")}
    >
      {meta}
      <span
        className={cn(
          "touch-visible flex items-center gap-0.5 opacity-100 transition-[opacity,transform] duration-200 ease-[var(--ease-out)] sm:opacity-0 sm:group-hover:translate-x-0 sm:group-hover:opacity-100 sm:group-focus-within:translate-x-0 sm:group-focus-within:opacity-100",
          align === "end" ? "sm:translate-x-1" : "sm:-translate-x-1"
        )}
      >
      <button
        type="button"
        onClick={handleCopy}
        data-tip={copied ? "Copied" : "Copy"}
        aria-label={copied ? "Copied" : "Copy message"}
        className={MSG_ACTION}
      >
        {copied ? <Check className="text-success" /> : <Copy />}
      </button>
      {role === "assistant" && (
        <button
          type="button"
          onClick={() => openSendToChannel(text)}
          data-tip="Send to a chat channel"
          aria-label="Send to a chat channel"
          className={MSG_ACTION}
        >
          <Send />
        </button>
      )}
      {branch && (
        <>
          <button
            type="button"
            onClick={() => forkFromMessage(seq)}
            data-tip="New thread with the conversation up to this message"
            aria-label="Fork from here"
            className={MSG_ACTION}
          >
            <GitBranch />
          </button>
          <button
            type="button"
            onClick={() => rewindToMessage(seq)}
            data-tip="Restore the workspace files to this point (asks first; the conversation is kept)"
            aria-label="Rewind files to here"
            className={MSG_ACTION}
          >
            <RotateCcw />
          </button>
        </>
      )}
      {role === "user" && ctx && seq != null && ctx.lastUserSeq === seq && (
        <button
          type="button"
          onClick={() => ctx.onEdit(text)}
          data-tip="Put this message back into the composer to edit and send it again"
          aria-label="Edit & resend"
          className={MSG_ACTION}
        >
          <Pencil />
        </button>
      )}
      </span>
    </div>
  );
}

/**
 * While text streams in, the characters added by the latest chunk fade in where they land
 * (the tail of the last text nodes is wrapped in a `.hespa-chunk` span after each render).
 */
function useChunkFade(ref: React.RefObject<HTMLDivElement | null>, html: string, active: boolean) {
  const prevLen = useRef(0);
  useLayoutEffect(() => {
    const root = ref.current;
    if (!root) return;
    const total = root.textContent?.length ?? 0;
    const added = total - prevLen.current;
    prevLen.current = total;
    if (!active || added <= 0 || added > 600 || prefersReducedMotion()) return;
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const nodes: Text[] = [];
    for (let n = walker.nextNode(); n; n = walker.nextNode()) nodes.push(n as Text);
    let left = added;
    for (let i = nodes.length - 1; i >= 0 && left > 0; i--) {
      const node = nodes[i];
      const len = node.data.length;
      if (!len) continue;
      const take = Math.min(left, len);
      left -= take;
      const tail = take === len ? node : node.splitText(len - take);
      const span = document.createElement("span");
      span.className = "hespa-chunk";
      tail.replaceWith(span);
      span.appendChild(tail);
    }
  }, [ref, html, active]);
}

const AssistantMessage = React.memo(function AssistantMessage({
  text,
  seq,
  streaming,
}: {
  text: string;
  seq?: number;
  streaming?: boolean;
}) {
  const renderedHtml = useMemo(() => renderMarkdown(text), [text]);
  const mdRef = useRef<HTMLDivElement | null>(null);
  useChunkFade(mdRef, renderedHtml, Boolean(streaming));

  return (
    <div className={cn("group flex flex-col gap-1.5", streaming && "hespa-fade")}>
      <div
        ref={mdRef}
        className={cn("hespa-md", streaming && "hespa-streaming")}
        dangerouslySetInnerHTML={{ __html: renderedHtml }}
      />
      {!streaming && <MessageActionBar text={text} seq={seq} role="assistant" />}
    </div>
  );
});

/**
 * Isolated streaming tail subscriber: only this small leaf component re-renders
 * on each `text_delta` / `thinking_delta` frame, leaving the historical timeline,
 * Sidebar, Topbar, Composer, and modals untouched.
 */
function LiveStreamTail({ onGrow }: { onGrow: () => void }) {
  const { liveText, liveThinking } = useStreaming();

  useEffect(() => {
    if (liveText || liveThinking) {
      onGrow();
    }
  }, [liveText, liveThinking, onGrow]);

  if (!liveText && !liveThinking) return null;

  return (
    <>
      {liveThinking && <ThoughtCard text={liveThinking} streaming />}
      {liveText && <AssistantMessage text={liveText} streaming />}
    </>
  );
}

const BtwPanel = React.memo(function BtwPanel({
  btwState,
  onDismiss,
}: {
  btwState: BtwState;
  onDismiss: () => void;
}) {
  const answerHtml = useMemo(
    () => (btwState.loading || btwState.error ? "" : renderMarkdown(btwState.answer || "(empty)")),
    [btwState.answer, btwState.loading, btwState.error]
  );

  return (
    <div className="w-full px-3 pb-2 sm:px-6">
      <div className="mx-auto max-w-[760px] space-y-2 rounded-xl border border-border bg-popover p-3.5 shadow-md">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <Badge variant="info">/btw</Badge>
            <span className="truncate text-xs font-medium text-foreground">
              {btwState.question}
            </span>
          </div>
          <Button
            variant="ghost"
            size="icon"
            className="h-7 w-7"
            onClick={onDismiss}
            aria-label="Dismiss side question"
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        </div>
        {btwState.loading ? (
          <div className="flex items-center gap-2 text-xs text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
            Thinking in isolated side turn…
          </div>
        ) : btwState.error ? (
          <div className="text-xs text-destructive">{btwState.error}</div>
        ) : (
          <div
            onClick={handleMarkdownCopyClick}
            className="hespa-md max-h-56 overflow-y-auto text-sm"
            dangerouslySetInnerHTML={{ __html: answerHtml }}
          />
        )}
      </div>
    </div>
  );
});

function UserAttachmentRow({ attachments, seq }: { attachments: Attachment[]; seq: number }) {
  const { activeSessionId, setLightbox } = useHespa();
  if (!attachments.length) return null;
  return (
    <div className="mb-1.5 flex flex-wrap gap-1.5">
      {attachments.map((att, idx) => {
        const name = att.kind === "file" ? att.filename : baseName(att.path);
        const imageUrl = att.kind === "image" ? attachmentUrl(activeSessionId, seq, idx) : null;
        if (imageUrl) {
          return (
            <button
              key={idx}
              type="button"
              onClick={() => setLightbox({ src: imageUrl, filename: name })}
              className="hespa-press group overflow-hidden rounded-md border border-border bg-muted/40 text-left cursor-pointer transition-colors hover:border-border-strong"
              aria-label={`Open image ${name}`}
            >
              <img
                src={imageUrl}
                alt={name}
                loading="lazy"
                className="h-24 max-w-[16rem] object-contain"
              />
              <span className="block max-w-[16rem] truncate px-1.5 py-0.5 font-mono text-2xs text-muted-foreground group-hover:text-foreground">
                {name}
              </span>
            </button>
          );
        }
        const badge = att.kind === "image" ? "IMG" : fileKindBadge(name, att.media_type);
        const sizeStr =
          att.kind === "file" && att.size_bytes ? ` · ${formatBytes(att.size_bytes)}` : "";
        return (
          <span
            key={idx}
            className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-background px-2 text-xs text-muted-foreground"
          >
            <Badge variant="secondary" className="h-4 px-1 text-[10px]">
              {badge}
            </Badge>
            <span className="max-w-[180px] truncate text-foreground">{name}</span>
            {sizeStr && <span>{sizeStr}</span>}
          </span>
        );
      })}
    </div>
  );
}

function EngineReadinessCard({ engines }: { engines: EngineAvailability[] }) {
  const visibleEngines = engines.filter((e) => e.engine !== "gemini" || e.available);
  if (!visibleEngines.length) return null;
  const readyCount = visibleEngines.filter((e) => e.available && e.logged_in).length;
  const gridColsClass =
    visibleEngines.length >= 4
      ? "sm:grid-cols-2 md:grid-cols-4"
      : visibleEngines.length === 3
        ? "sm:grid-cols-3"
        : "sm:grid-cols-2";
  return (
    <div className="w-full space-y-3 rounded-xl border border-border bg-card p-4 text-left shadow-xs">
      <div className="flex items-center justify-between gap-2">
        <span className="text-sm font-medium text-foreground">Engine readiness</span>
        <Badge variant={readyCount > 0 ? "success" : "warning"}>
          {readyCount}/{visibleEngines.length} ready
        </Badge>
      </div>
      <div className={cn("grid gap-2", gridColsClass)}>
        {visibleEngines.map((eng) => {
          const ready = eng.available && eng.logged_in;
          return (
            <div
              key={eng.engine}
              className="flex flex-col gap-1 rounded-lg border border-border bg-background p-2.5"
            >
              <div className="flex items-center justify-between gap-1.5">
                <span className="text-xs font-medium text-foreground">
                  {engineDisplayName(eng.engine)}
                </span>
                {ready ? (
                  <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-success" />
                ) : eng.available ? (
                  <AlertCircle className="h-3.5 w-3.5 shrink-0 text-warning" />
                ) : (
                  <XCircle className="h-3.5 w-3.5 shrink-0 text-muted-foreground/60" />
                )}
              </div>
              <div className="truncate text-2xs text-muted-foreground">
                {ready
                  ? [
                      eng.version || "ready",
                      eng.models?.length
                        ? `${eng.models.length} ${eng.models.length === 1 ? "model" : "models"}`
                        : null,
                    ]
                      .filter(Boolean)
                      .join(" · ")
                  : eng.available
                    ? "installed · sign in"
                    : "not found on PATH"}
              </div>
            </div>
          );
        })}
      </div>
      {readyCount === 0 && (
        <p className="text-2xs text-muted-foreground">
          Install at least one official CLI (<code className="font-mono">claude</code>,{" "}
          <code className="font-mono">codex</code>, or <code className="font-mono">agy</code>) and
          sign in with <code className="font-mono">hespa doctor</code>.
        </p>
      )}
    </div>
  );
}

/** Usage summary parts of a `turn_meta` row (none: the row is not rendered). */
function turnMetaParts(u: TurnUsage): string[] {
  const parts: string[] = [];
  if (u.duration_ms) parts.push(formatDuration(u.duration_ms));
  if (u.input_tokens || u.output_tokens) {
    parts.push(`${formatTokens(u.input_tokens)}→${formatTokens(u.output_tokens)} tok`);
  }
  if (u.cache_read_tokens) parts.push(`cache ${formatTokens(u.cache_read_tokens)}`);
  if (u.cost_usd) parts.push(`$${u.cost_usd.toFixed(4)}`);
  return parts;
}

/** Whether `item` renders anything (empty usage rows do not). */
function isRenderedItem(item: TimelineItem): boolean {
  return item.kind !== "turn_meta" || turnMetaParts(item.usage).length > 0;
}

/** Quiet send time under a message. */
function MessageTime({ ts }: { ts: string }) {
  return (
    <time dateTime={ts} className="px-1 text-2xs text-subtle-foreground tabular-nums">
      {formatTime(ts)}
    </time>
  );
}

/** Centered label between two hairlines (goal / loop / compaction markers). */
function Divider({ icon: Icon, children }: { icon?: typeof Target; children: React.ReactNode }) {
  return (
    <div role="separator" className="flex items-center gap-3 py-1 text-2xs text-subtle-foreground">
      <div className="h-px flex-1 bg-border" />
      <span className="flex min-w-0 items-center gap-1.5 text-center">
        {Icon && <Icon aria-hidden className="h-3 w-3 shrink-0" />}
        <span className="min-w-0">{children}</span>
      </span>
      <div className="h-px flex-1 bg-border" />
    </div>
  );
}

/** Kinds that read as part of the agent's working trace (stacked tightly). */
const TRACE_KINDS = new Set<TimelineItem["kind"]>(["tool", "thinking", "task", "tool_images"]);

/** Top spacing of a timeline row from the kind of the row above it: turns breathe, a
 * run of tool calls stacks into one trace, usage lines hug the reply they belong to. */
function rowGap(prev: TimelineItem | undefined, item: TimelineItem): string {
  if (!prev) return "";
  if (item.kind === "user") return "pt-8";
  if (prev.kind === "user") return "pt-5";
  if (item.kind === "turn_meta") return "pt-1";
  if (TRACE_KINDS.has(item.kind) && TRACE_KINDS.has(prev.kind)) return "pt-0.5";
  if (TRACE_KINDS.has(item.kind) || TRACE_KINDS.has(prev.kind)) return "pt-3";
  return "pt-4";
}

/** One timeline row; memoized because items are replaced, never mutated. */
const TimelineRow = React.memo(function TimelineRow({ item }: { item: TimelineItem }) {
  if (item.kind === "user") {
    return (
      <div key={item.id} className="group flex max-w-[min(85%,620px)] flex-col items-end gap-1 self-end">
        <div className="max-w-full rounded-2xl rounded-br-md bg-secondary px-3.5 py-2 text-base text-secondary-foreground">
          <UserAttachmentRow attachments={item.attachments} seq={item.seq} />
          {item.text && (
            <div className="whitespace-pre-wrap break-words leading-relaxed">
              {item.text}
            </div>
          )}
        </div>
        {item.text ? (
          <MessageActionBar
            text={item.text}
            seq={item.seq}
            role="user"
            align="end"
            meta={item.ts ? <MessageTime ts={item.ts} /> : undefined}
          />
        ) : item.ts ? (
          <MessageTime ts={item.ts} />
        ) : null}
      </div>
    );
  }
  if (item.kind === "thinking") {
    return (
      <ThoughtCard
        key={item.id}
        text={item.text}
        durationMs={item.duration_ms}
      />
    );
  }
  if (item.kind === "assistant") {
    return <AssistantMessage key={item.id} text={item.text} seq={item.seq} />;
  }
  if (item.kind === "tool") {
    return isAgentToolItem(item) ? (
      <AgentCard key={item.id} item={item} />
    ) : (
      <ToolCard key={item.id} item={item} />
    );
  }
  if (item.kind === "task") {
    return <TaskRow key={item.id} item={item} />;
  }
  if (item.kind === "deliverables") {
    return <DeliverablesStrip key={item.id} files={item.files} />;
  }
  if (item.kind === "task_list") {
    return <TaskListCard key={item.id} items={item.items} />;
  }
  if (item.kind === "tool_images") {
    return <ToolImageStrip key={item.id} images={item.images} />;
  }
  if (item.kind === "notice") {
    return (
      <div
        key={item.id}
        className={cn(
          "flex items-start gap-2 rounded-lg px-3 py-2 text-sm",
          item.err ? "bg-danger-soft text-destructive" : "bg-muted text-muted-foreground"
        )}
      >
        {item.err ? (
          <AlertCircle aria-hidden className="mt-[3px] h-3.5 w-3.5 shrink-0" />
        ) : (
          <Info aria-hidden className="mt-[3px] h-3.5 w-3.5 shrink-0 text-subtle-foreground" />
        )}
        <span className="min-w-0 break-words">{item.text}</span>
      </div>
    );
  }
  if (item.kind === "goal_divider") {
    return (
      <Divider key={item.id} icon={Target}>
        Goal {item.status} · turn {item.turns_used} of {item.max_turns}
        {item.detail ? ` · ${item.detail}` : ""}
      </Divider>
    );
  }
  if (item.kind === "loop_divider") {
    return (
      <Divider key={item.id} icon={Repeat}>
        Loop tick {item.tick}
        {item.max_ticks > 0 ? ` of ${item.max_ticks}` : ""}
        {item.detail ? ` · ${item.detail}` : ""}
      </Divider>
    );
  }
  if (item.kind === "compact_divider") {
    return (
      <Divider key={item.id}>
        {contextCompactedLabel(item.trigger, item.pre_tokens, item.post_tokens)}
      </Divider>
    );
  }
  if (item.kind === "turn_meta") {
    const parts = turnMetaParts(item.usage);
    if (!parts.length) return null;
    return (
      <div key={item.id} className="text-2xs text-subtle-foreground tabular-nums">
        {parts.join(" · ")}
      </div>
    );
  }
  return null;
});

/** Above this many rows (or once a paged history has older pages) the timeline is virtualized. */
const VIRTUALIZE_AT = 150;
/** First-guess row height before a row is measured. */
const ESTIMATED_ROW_PX = 96;
/** Scrolling this close to the top loads the next older page. */
const LOAD_OLDER_AT_PX = 400;
/** Distance from the bottom that still counts as following new messages. */
const FOLLOW_BOTTOM_PX = 140;
/** How long after a wheel / touch / key event scroll events count as the user's. */
const USER_SCROLL_MS = 600;
/** Keys that scroll the timeline when it has focus. */
const SCROLL_KEYS = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);

/** Kinds that arrive through the streaming tail (already faded in there). */
const STREAMED_KINDS = new Set<TimelineItem["kind"]>(["assistant", "thinking"]);

/**
 * Which rows just arrived live (and should rise in): ids first seen after the view has
 * settled, a few at a time. History loads, view switches and rows the virtualizer mounts
 * while scrolling do not animate.
 */
interface ArrivalState {
  view: string | null | undefined;
  seen: Set<string>;
  fresh: Map<string, number>;
  readyAt: number;
}

function trackArrivals(r: ArrivalState, viewKey: string | null, items: TimelineItem[]): (item: TimelineItem) => boolean {
  const now = performance.now();
  if (r.view !== viewKey) {
    r.view = viewKey;
    r.seen = new Set();
    r.fresh = new Map();
    r.readyAt = now + 800;
  }
  const newIds: string[] = [];
  for (const it of items) if (!r.seen.has(it.id)) newIds.push(it.id);
  const animate = now >= r.readyAt && newIds.length <= 4;
  for (const id of newIds) {
    r.seen.add(id);
    if (animate) r.fresh.set(id, now);
  }
  return (item) => {
    if (STREAMED_KINDS.has(item.kind)) return false;
    const t = r.fresh.get(item.id);
    return t !== undefined && now - t < 500;
  };
}

function useArrivals(viewKey: string | null, items: TimelineItem[]): (item: TimelineItem) => boolean {
  const st = useRef<ArrivalState>({ view: undefined, seen: new Set(), fresh: new Map(), readyAt: 0 });
  return trackArrivals(st.current, viewKey, items);
}

export function Timeline({ onPrefillComposer }: { onPrefillComposer: (text: string) => void }) {
  const {
    bots,
    engines,
    sessionsByBot,
    activeBotId,
    activeSessionId,
    activeRoomId,
    rooms,
    roomMessages,
    activeRemote,
    timelineItems,
    isStreaming,
    btwState,
    setBtwState,
    setCreateBotOpen,
    setActiveView,
    openThreadModal,
    setPaletteOpen,
    setGoalModalOpen,
    setLoopModalOpen,
    jumpTarget,
    consumeJump,
    showToast,
    historyWindow,
    loadOlderHistory,
    loadNewerHistory,
    loadHistoryAround,
    loadLatestHistory,
  } = useHespa();

  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  /** The view follows new content at the bottom. Only user scrolls (see
   * [`noteUserScroll`]) unpin it: programmatic and layout-driven scroll events (rows
   * measured by the virtualizer, content swapped in) must not, or a long live turn stops
   * being followed on a slow machine. */
  const pinnedRef = useRef(true);
  /** Scroll events until this time (`performance.now()`) count as the user's. */
  const userScrollUntilRef = useRef(0);
  const pointerDownRef = useRef(false);
  const prevScrollHeightRef = useRef(0);
  const prevFirstIdRef = useRef<string | null>(null);
  /** The view (session / room) the timeline was virtualized for. */
  const virtualViewRef = useRef<string | null>(null);
  const needsInitialScrollRef = useRef(true);
  const handledJumpRef = useRef<number | null>(null);
  const [showJump, setShowJump] = useState(false);

  const activeBot = bots.find((b) => b.id === activeBotId) || null;
  const activeSession =
    activeBot && activeSessionId
      ? (sessionsByBot[activeBot.id] || []).find((s) => s.id === activeSessionId) || null
      : null;
  const activeRoom = activeRoomId ? rooms.find((r) => r.id === activeRoomId) || null : null;
  const currentRoomMsgs = activeRoom ? roomMessages[activeRoom.id] || [] : [];

  const viewKey = activeRoomId ?? activeRemote?.sessionId ?? activeSessionId;
  const pagedWindow =
    historyWindow &&
    !activeRoom &&
    historyWindow.sessionId === (activeRemote ? activeRemote.sessionId : activeSessionId)
      ? historyWindow
      : null;
  /** The loaded window does not reach the live tail (a window around an older message). */
  const detached = Boolean(pagedWindow?.hasNewer);
  const latest = usePresence(showJump || detached, 160);
  const renderable = useMemo(() => timelineItems.filter(isRenderedItem), [timelineItems]);
  const arrived = useArrivals(viewKey, renderable);
  // Once a view is virtualized it stays so (switching modes would jump the scroll position).
  if (!activeRoom && (renderable.length > VIRTUALIZE_AT || pagedWindow?.hasOlder)) {
    virtualViewRef.current = viewKey;
  }
  const virtual = !activeRoom && virtualViewRef.current === viewKey;
  const virtualizer = useVirtualizer({
    count: virtual ? renderable.length : 0,
    getScrollElement: () => scrollerRef.current,
    estimateSize: () => ESTIMATED_ROW_PX,
    getItemKey: (index) => renderable[index]?.id ?? index,
    overscan: 6,
    scrollMargin: listRef.current?.offsetTop ?? 0,
  });

  const updateJumpVisibility = useCallback(() => {
    const el = scrollerRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    setShowJump(dist > FOLLOW_BOTTOM_PX);
  }, []);

  /** Keeps the newest content in view while the user follows the bottom. */
  const followBottom = useCallback(() => {
    const el = scrollerRef.current;
    if (!el) return;
    if (pinnedRef.current) el.scrollTop = el.scrollHeight;
    prevScrollHeightRef.current = el.scrollHeight;
    updateJumpVisibility();
  }, [updateJumpVisibility]);

  /** Marks the next scroll events as the user's own (wheel, touch, keys, scrollbar). */
  const noteUserScroll = useCallback(() => {
    userScrollUntilRef.current = performance.now() + USER_SCROLL_MS;
  }, []);
  const noteUserScrollKey = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (SCROLL_KEYS.has(e.key)) noteUserScroll();
    },
    [noteUserScroll]
  );

  const handleScroll = useCallback(() => {
    const el = scrollerRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const byUser = pointerDownRef.current || performance.now() < userScrollUntilRef.current;
    if (dist < FOLLOW_BOTTOM_PX && !pagedWindow?.hasNewer) {
      pinnedRef.current = true;
    } else if (byUser || pagedWindow?.hasNewer) {
      // Only the user leaves the bottom; a detached window never follows it (newer pages
      // append below the view).
      pinnedRef.current = false;
    } else if (pinnedRef.current) {
      // Rows measured above the view or the switch to virtual rendering moved the
      // position while following: stay at the bottom.
      window.requestAnimationFrame(followBottom);
    }
    prevScrollHeightRef.current = el.scrollHeight;
    setShowJump(dist > FOLLOW_BOTTOM_PX);
    if (el.scrollTop < LOAD_OLDER_AT_PX && pagedWindow?.hasOlder && !pagedWindow.loading) {
      loadOlderHistory();
    }
    if (dist < LOAD_OLDER_AT_PX && pagedWindow?.hasNewer && !pagedWindow.loadingNewer) {
      loadNewerHistory();
    }
  }, [pagedWindow, loadOlderHistory, loadNewerHistory, followBottom]);

  useEffect(() => {
    const release = () => {
      pointerDownRef.current = false;
    };
    window.addEventListener("pointerup", release);
    window.addEventListener("pointercancel", release);
    return () => {
      window.removeEventListener("pointerup", release);
      window.removeEventListener("pointercancel", release);
    };
  }, []);

  const jumpToLatest = useCallback(() => {
    pinnedRef.current = true;
    if (pagedWindow?.hasNewer) {
      loadLatestHistory();
      return;
    }
    if (virtual && renderable.length > 0) {
      // Rows below are only estimated: let the virtualizer measure its way down.
      virtualizer.scrollToIndex(renderable.length - 1, { align: "end" });
      return;
    }
    scrollerRef.current?.scrollTo({
      top: scrollerRef.current.scrollHeight,
      behavior: "smooth",
    });
  }, [pagedWindow, loadLatestHistory, virtual, renderable.length, virtualizer]);

  useEffect(() => {
    needsInitialScrollRef.current = true;
    pinnedRef.current = true;
    prevFirstIdRef.current = null;
    const el = scrollerRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    setShowJump(false);
  }, [activeSessionId, activeRoomId, activeRemote?.sessionId]);

  // Rows measured after rendering (virtualized rows, images, code) grow the content:
  // stay at the bottom while following it.
  useEffect(() => {
    const content = contentRef.current;
    if (!content || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => followBottom());
    observer.observe(content);
    return () => observer.disconnect();
  }, [followBottom]);

  useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    const firstId = renderable[0]?.id ?? null;
    const prevFirst = prevFirstIdRef.current;
    prevFirstIdRef.current = firstId;
    if (needsInitialScrollRef.current) {
      if (renderable.length > 0 || currentRoomMsgs.length > 0) {
        el.scrollTop = el.scrollHeight;
        needsInitialScrollRef.current = false;
        pinnedRef.current = true;
      }
    } else if (
      prevFirst &&
      firstId !== prevFirst &&
      renderable.some((it, i) => i > 0 && it.id === prevFirst)
    ) {
      // An older page was prepended: keep the rows on screen where they were.
      el.scrollTop += el.scrollHeight - prevScrollHeightRef.current;
    } else if (pinnedRef.current) {
      el.scrollTop = el.scrollHeight;
    }
    prevScrollHeightRef.current = el.scrollHeight;
    updateJumpVisibility();
  }, [renderable, currentRoomMsgs.length, updateJumpVisibility]);

  // Scroll to a message for search hits and `#seq-<n>` links, then highlight it briefly.
  useEffect(() => {
    if (!jumpTarget || jumpTarget.sessionId !== activeSessionId || activeRoom || activeRemote) return;
    if (handledJumpRef.current === jumpTarget.nonce) return;
    const load = jumpHistoryLoad(pagedWindow, jumpTarget.sessionId, jumpTarget.seq);
    if (load.kind !== "none") {
      // The message is outside the loaded window: load down to it when it is close,
      // else a window around it, then come back.
      if (load.kind === "older" && !pagedWindow?.loading) loadOlderHistory(load.downToSeq);
      if (load.kind === "around" && !pagedWindow?.loadingNewer) loadHistoryAround(load.seq);
      const timer = window.setTimeout(() => {
        consumeJump();
        showToast("Message not found in loaded history", false);
      }, 15000);
      return () => window.clearTimeout(timer);
    }
    if (timelineItems.length === 0) {
      // The replay has not arrived yet (or the thread is empty): give up after a while.
      const timer = window.setTimeout(() => {
        consumeJump();
        showToast("Message not found in loaded history", false);
      }, 6000);
      return () => window.clearTimeout(timer);
    }
    const target = pickJumpTarget(
      renderable.map((it) => it.id),
      jumpTarget.seq
    );
    handledJumpRef.current = jumpTarget.nonce;
    if (!target) {
      consumeJump();
      showToast("Message not found in loaded history", false);
      return;
    }
    needsInitialScrollRef.current = false;
    pinnedRef.current = false;
    const index = renderable.findIndex((it) => it.id === target.id);
    // A virtualized row is only mounted once it is scrolled into range.
    if (virtual && index >= 0) virtualizer.scrollToIndex(index, { align: "center" });
    const highlight = () => {
      consumeJump();
      const wrapper = scrollerRef.current?.querySelector<HTMLElement>(
        `[data-tl-id="${CSS.escape(target.id)}"]`
      );
      const el = (wrapper?.firstElementChild as HTMLElement | null) ?? null;
      if (!el) return;
      const reduce = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
      el.scrollIntoView({ block: "center", behavior: reduce || virtual ? "auto" : "smooth" });
      el.classList.add("hespa-jump-highlight");
      window.setTimeout(() => el.classList.remove("hespa-jump-highlight"), 2200);
      updateJumpVisibility();
    };
    // Two frames: the virtualizer renders and measures the target row first.
    window.requestAnimationFrame(() => window.requestAnimationFrame(highlight));
    if (!target.exact) showToast("Showing the closest message to the link", true);
  }, [
    jumpTarget,
    activeSessionId,
    activeRoom,
    activeRemote,
    timelineItems,
    renderable,
    pagedWindow,
    loadOlderHistory,
    loadHistoryAround,
    virtual,
    virtualizer,
    consumeJump,
    showToast,
    updateJumpVisibility,
  ]);

  const isEmptySession =
    !activeRoom &&
    !activeRemote &&
    Boolean(activeBot && activeSession) &&
    timelineItems.length === 0 &&
    !isStreaming;

  const newestUserSeq = useMemo(() => lastUserSeq(timelineItems), [timelineItems]);
  const messageActions = useMemo<MessageActionsCtx>(
    () => ({
      canBranch: !activeRoom && !activeRemote && Boolean(activeSession),
      lastUserSeq: newestUserSeq,
      onEdit: onPrefillComposer,
    }),
    [activeRoom, activeRemote, activeSession, newestUserSeq, onPrefillComposer]
  );

  return (
    <MessageActionsContext.Provider value={messageActions}>
      <div className="relative flex min-h-0 flex-1 flex-col">
        <div
          ref={scrollerRef}
          data-testid="timeline-scroll"
          onScroll={handleScroll}
          onWheel={noteUserScroll}
          onTouchMove={noteUserScroll}
          onKeyDown={noteUserScrollKey}
          onPointerDown={() => {
            // Dragging the scrollbar: every scroll while the pointer is down is the user's.
            pointerDownRef.current = true;
          }}
          onClick={handleMarkdownCopyClick}
          className="relative min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 pb-8 pt-6 sm:px-8"
        >
          <div
            ref={contentRef}
            className={cn(
              "mx-auto flex w-full max-w-[760px] flex-col",
              (activeRoom || (!activeBot && !activeRemote) || isEmptySession) && "gap-4"
            )}
          >
            {/* Room Mode */}
            {activeRoom ? (
              currentRoomMsgs.length === 0 ? (
                <div className="mx-auto mt-20 flex max-w-md flex-col items-center gap-2 text-center">
                  <span aria-hidden className="mb-2 grid h-11 w-11 place-items-center rounded-xl border border-border bg-card text-muted-foreground shadow-xs">
                    <Hash className="h-5 w-5" />
                  </span>
                  <h2 className="text-lg font-semibold text-foreground">
                    # {activeRoom.name}
                  </h2>
                  <p className="text-sm text-muted-foreground text-pretty">
                    Mention any participating bot with <code className="font-mono">@name</code> to start a multi-bot War-Room turn.
                  </p>
                </div>
              ) : (
                currentRoomMsgs.map((m) =>
                  m.sender === "user" ? (
                    <div key={m.id} className="flex max-w-[min(85%,620px)] flex-col items-end gap-1 self-end">
                      <div className="max-w-full rounded-2xl rounded-br-md bg-secondary px-3.5 py-2 text-base text-secondary-foreground">
                        <div className="whitespace-pre-wrap break-words leading-relaxed">{m.text}</div>
                      </div>
                      <MessageTime ts={m.ts} />
                    </div>
                  ) : (
                    <div key={m.id} className="space-y-1.5">
                      <div className="flex items-center gap-2">
                        <span
                          aria-hidden
                          className="grid h-5 w-5 place-items-center rounded-[5px] border border-border bg-card text-[10px] font-semibold text-muted-foreground"
                        >
                          {m.sender.slice(0, 1).toUpperCase()}
                        </span>
                        <span className="text-sm font-medium text-foreground">@{m.sender}</span>
                        <MessageTime ts={m.ts} />
                      </div>
                      <AssistantMessage text={m.text} />
                    </div>
                  )
                )
              )
            ) : !activeBot && !activeRemote ? (
              /* No bots / guided onboarding with engine readiness */
              <div className="mx-auto mt-16 flex w-full max-w-xl flex-col items-center gap-5 text-center">
                <div className="hespa-float grid h-14 w-14 place-items-center rounded-2xl border border-border bg-card text-foreground shadow-sm">
                  <HespaMark className="h-9 w-9" />
                </div>
                <div className="space-y-2">
                  <h2 className="text-xl font-semibold text-foreground">
                    {bots.length ? "Select a thread" : "Welcome to Hespa"}
                  </h2>
                  <p className="mx-auto max-w-md text-sm text-pretty text-muted-foreground">
                    Run official Claude Code, Codex, and Antigravity CLIs untouched with multi-agent Kanban, cognitive memory, and Tailscale streaming.
                  </p>
                </div>
                {!bots.length && <EngineReadinessCard engines={engines} />}
                <div className="flex flex-wrap justify-center gap-2 pt-1">
                  {!bots.length && (
                    <Button variant="default" onClick={() => setCreateBotOpen(true)}>
                      <Plus className="h-3.5 w-3.5" />
                      New Bot
                    </Button>
                  )}
                  <Button variant="outline" onClick={() => setPaletteOpen(true)}>
                    <Search className="h-3.5 w-3.5" />
                    Command palette
                  </Button>
                </div>
              </div>
            ) : isEmptySession && activeBot && activeSession ? (
              /* Empty local session quick actions */
              <div className="mx-auto mt-[12vh] flex max-w-lg flex-col items-center gap-3 text-center">
                <span aria-hidden className="hespa-float mb-1">
                  <BotAvatar name={activeBot.name} className="h-11 w-11 rounded-xl text-base" />
                </span>
                <h2 className="text-lg font-semibold text-foreground">
                  {activeBot.name} / {activeSession.title || "Main"}
                </h2>
                <p className="max-w-full font-mono text-xs break-all text-subtle-foreground">
                  {activeSession.worktree_path || activeBot.workspace_path}
                </p>
                <div className="flex max-w-md flex-wrap justify-center gap-2 pt-3">
                  <Button variant="outline" size="sm" onClick={() => setActiveView("kanban")}>
                    <Kanban className="h-3.5 w-3.5" />
                    Kanban
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => setGoalModalOpen(true)}
                  >
                    <Target className="h-3.5 w-3.5" />
                    Set /goal
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => setLoopModalOpen(true)}
                  >
                    <Repeat className="h-3.5 w-3.5" />
                    Set /loop
                  </Button>
                  <Button variant="outline" size="sm" onClick={() => setActiveView("memory")}>
                    <Brain className="h-3.5 w-3.5" />
                    Memory
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => openThreadModal("thread", true)}
                  >
                    <GitBranch className="h-3.5 w-3.5" />
                    Worktree
                  </Button>
                  <Button variant="outline" size="sm" onClick={() => setPaletteOpen(true)}>
                    <Sparkles className="h-3.5 w-3.5" />
                    All commands
                  </Button>
                </div>
              </div>
            ) : (
              /* Standard session / remote live session timeline */
              <>
                {virtual && pagedWindow && !pagedWindow.hasOlder && (
                  // Same height as the button it replaces, so the rows below do not move.
                  <div className="flex h-8 items-center justify-center text-xs text-muted-foreground">
                    Start of the conversation
                  </div>
                )}
                {pagedWindow?.hasOlder && (
                  <div className="flex h-8 items-center justify-center">
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={pagedWindow.loading}
                      onClick={() => loadOlderHistory()}
                      className="text-xs text-muted-foreground"
                    >
                      {pagedWindow.loading ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <ArrowUp className="h-3.5 w-3.5" />
                      )}
                      {pagedWindow.loading ? "Loading older messages…" : "Load older messages"}
                    </Button>
                  </div>
                )}
                {virtual ? (
                  <div
                    ref={listRef}
                    data-testid="timeline-virtual"
                    className="relative w-full"
                    style={{ height: virtualizer.getTotalSize() }}
                  >
                    {virtualizer.getVirtualItems().map((row) => {
                      const item = renderable[row.index];
                      return (
                        <div
                          key={row.key}
                          data-index={row.index}
                          data-tl-id={item.id}
                          ref={virtualizer.measureElement}
                          className={cn(
                            "absolute left-0 top-0 flex w-full flex-col",
                            rowGap(renderable[row.index - 1], item),
                            arrived(item) && "hespa-rise"
                          )}
                          style={{
                            transform: `translateY(${row.start - virtualizer.options.scrollMargin}px)`,
                          }}
                        >
                          <TimelineRow item={item} />
                        </div>
                      );
                    })}
                  </div>
                ) : (
                  renderable.map((item, idx) => (
                    // The wrapper carries the jump anchor and the row's spacing.
                    <div
                      key={item.id}
                      data-tl-id={item.id}
                      className={cn("flex flex-col", rowGap(renderable[idx - 1], item), arrived(item) && "hespa-rise")}
                    >
                      <TimelineRow item={item} />
                    </div>
                  ))
                )}

                {pagedWindow?.hasNewer && (
                  <div className="flex h-8 items-center justify-center">
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={pagedWindow.loadingNewer}
                      onClick={() => loadNewerHistory()}
                      className="text-xs text-muted-foreground"
                    >
                      {pagedWindow.loadingNewer ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <ArrowDown className="h-3.5 w-3.5" />
                      )}
                      {pagedWindow.loadingNewer ? "Loading newer messages…" : "Load newer messages"}
                    </Button>
                  </div>
                )}
                {!detached && (
                  <div className="flex flex-col gap-3 empty:hidden [&:not(:empty)]:pt-4">
                    <LiveStreamTail onGrow={followBottom} />
                  </div>
                )}
              </>
            )}
          </div>
        </div>

        {/* Floating Jump-to-Latest Button */}
        {latest.mounted && (
          <button
            type="button"
            data-testid="timeline-latest"
            onClick={jumpToLatest}
            data-state={latest.state}
            inert={latest.state === "closed" || undefined}
            className="hespa-latest absolute bottom-3 left-1/2 z-20 inline-flex h-9 -translate-x-1/2 items-center gap-1.5 rounded-full border border-border bg-popover pl-3 pr-3.5 text-xs font-medium text-foreground shadow-md hover:bg-accent cursor-pointer sm:h-8"
          >
            <ArrowDown className="h-3.5 w-3.5" />
            Latest
          </button>
        )}

        {/* /btw Side-Question Panel */}
        {btwState && <BtwPanel btwState={btwState} onDismiss={() => setBtwState(null)} />}

        {/* Pending permission prompts, questions and plan reviews */}
        <PromptStack />
      </div>
    </MessageActionsContext.Provider>
  );
}
