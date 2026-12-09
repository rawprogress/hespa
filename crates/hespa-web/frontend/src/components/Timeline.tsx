import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowDown,
  Bot as BotIcon,
  Brain,
  Check,
  CheckCircle2,
  ChevronRight,
  Circle,
  Copy,
  Download,
  GitBranch,
  Kanban,
  ListChecks,
  Loader2,
  Repeat,
  ShieldAlert,
  Sparkles,
  Target,
  X,
  XCircle,
} from "lucide-react";
import { TaskStatusIcon, statusTextClass, useNowTicker } from "@/components/BackgroundTasks";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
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
  isEditTool,
  summarizeToolInput,
} from "@/lib/format";
import { computeLineDiff, renderMarkdown } from "@/lib/markdown";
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
  PendingPermission,
  SubagentStep,
  TaskListItem,
  TaskTimelineItem,
  ToolImageRef,
  ToolTimelineItem,
} from "@/lib/types";
import { cn } from "@/lib/utils";

const DiffBlock = React.memo(function DiffBlock({
  oldStr,
  newStr,
}: {
  oldStr: unknown;
  newStr: unknown;
}) {
  const rows = useMemo(() => computeLineDiff(oldStr, newStr), [oldStr, newStr]);
  return (
    <div className="diff-block">
      {rows.map((r, i) => (
        <div key={i} className={`diff-line ${r.type}`}>
          <span className="diff-sign">{r.type === "add" ? "+" : r.type === "del" ? "-" : " "}</span>
          <span>{r.line}</span>
        </div>
      ))}
    </div>
  );
});

const ToolCard = React.memo(function ToolCard({ item }: { item: ToolTimelineItem }) {
  const [open, setOpen] = useState(false);
  const hasResult = item.result !== null;
  const summary = summarizeToolInput(item.tool_name, item.input);
  const edit = isEditTool(item.tool_name, item.input);
  const inputObj =
    item.input && typeof item.input === "object"
      ? (item.input as Record<string, unknown>)
      : null;

  return (
    <div
      className={cn(
        "rounded-lg border bg-card/70 transition-colors",
        item.is_error ? "border-destructive/40" : "border-border"
      )}
    >
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="flex w-full items-center gap-2 px-3 py-2 text-left text-xs hover:bg-accent/50 rounded-lg cursor-pointer"
      >
        {!hasResult ? (
          <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-sky-400" />
        ) : item.is_error ? (
          <X className="h-3.5 w-3.5 shrink-0 text-destructive" />
        ) : (
          <Check className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
        )}
        <span className="font-mono font-semibold text-foreground shrink-0">{item.tool_name}</span>
        {summary && (
          <span className="min-w-0 flex-1 truncate font-mono text-muted-foreground">
            {summary}
          </span>
        )}
        <ChevronRight
          className={cn(
            "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
            open && "rotate-90"
          )}
        />
      </button>
      {item.images?.length ? (
        <div className="border-t border-border px-3 py-2">
          <ToolImageStrip images={item.images} />
        </div>
      ) : null}

      {open && (
        <div className="space-y-3 border-t border-border p-3">
          {edit && inputObj ? (
            Array.isArray(inputObj.edits) ? (
              (inputObj.edits as { old_string?: string; new_string?: string }[]).map((e, idx) => (
                <div key={idx} className="space-y-1">
                  <div className="font-mono text-[11px] font-medium text-muted-foreground">
                    Diff #{idx + 1}
                  </div>
                  <DiffBlock oldStr={e.old_string} newStr={e.new_string} />
                </div>
              ))
            ) : (
              <div className="space-y-1">
                <div className="font-mono text-[11px] font-medium text-muted-foreground">
                  Diff{inputObj.file_path ? ` · ${String(inputObj.file_path)}` : ""}
                </div>
                <DiffBlock oldStr={inputObj.old_string} newStr={inputObj.new_string} />
              </div>
            )
          ) : item.input != null ? (
            <div className="space-y-1">
              <div className="font-mono text-[11px] font-medium text-muted-foreground">Input</div>
              <pre className="max-h-64 overflow-auto rounded-md border border-border bg-background p-2.5 font-mono text-xs text-muted-foreground">
                {typeof item.input === "string" ? item.input : JSON.stringify(item.input, null, 2)}
              </pre>
            </div>
          ) : null}

          {hasResult && (
            <div className="space-y-1">
              <div className="font-mono text-[11px] font-medium text-muted-foreground">
                {item.is_error ? "Error" : "Output"}
              </div>
              <pre
                className={cn(
                  "max-h-72 overflow-auto rounded-md border border-border bg-background p-2.5 font-mono text-xs whitespace-pre-wrap break-words",
                  item.is_error ? "text-destructive" : "text-foreground/90"
                )}
              >
                {item.result || "(empty)"}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  );
});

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
    <div className="rounded-lg border border-border/70 bg-muted/30">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-xs text-muted-foreground hover:text-foreground cursor-pointer"
      >
        {streaming ? (
          <Loader2 className="h-3 w-3 animate-spin text-sky-400" />
        ) : (
          <ChevronRight className={cn("h-3 w-3 transition-transform", open && "rotate-90")} />
        )}
        <span className="font-medium">
          Thought
          {streaming
            ? " · streaming"
            : durationMs
              ? ` · ${formatDuration(durationMs)}`
              : ""}
        </span>
      </button>
      {open && (
        <div className="border-t border-border/60 px-3 py-2 font-mono text-xs whitespace-pre-wrap text-muted-foreground">
          {text}
        </div>
      )}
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
      <div className="text-[13px]">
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
        "rounded-lg border bg-card/70 transition-colors",
        tone === "error" ? "border-destructive/40" : "border-border"
      )}
    >
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        className="flex w-full flex-col gap-0.5 rounded-lg px-3 py-2 text-left text-xs hover:bg-accent/50 cursor-pointer"
      >
        <span className="flex w-full items-center gap-2">
          <TaskStatusIcon tone={tone} />
          <BotIcon className="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden />
          <span className="shrink-0 font-mono font-semibold text-foreground">{item.tool_name}</span>
          {subagentType && (
            <Badge variant="outline" className="shrink-0">
              {subagentType}
            </Badge>
          )}
          <span className="min-w-0 flex-1 truncate text-foreground/90">{description}</span>
          {backgrounded && (
            <Badge variant="secondary" className="hidden shrink-0 sm:inline-flex">
              background
            </Badge>
          )}
          <span
            className={cn(
              "shrink-0 font-mono text-[11px] tabular-nums",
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
          <span className="block truncate pl-[22px] font-mono text-[11px] text-muted-foreground">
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

      {open && (
        <div className="space-y-3 border-t border-border p-3">
          {input.prompt && (
            <div className="space-y-1">
              <div className="font-mono text-[11px] font-medium text-muted-foreground">Prompt</div>
              <pre className="max-h-40 overflow-auto rounded-md border border-border bg-background p-2.5 font-mono text-xs whitespace-pre-wrap break-words text-muted-foreground">
                {input.prompt}
              </pre>
            </div>
          )}

          <div className="space-y-1">
            <div className="flex items-center justify-between font-mono text-[11px] font-medium text-muted-foreground">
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
              <div className="flex items-center gap-1.5 pl-3 font-mono text-[11px] text-muted-foreground">
                <Loader2 className="h-3 w-3 animate-spin text-sky-400" aria-hidden />
                {live?.activity || (live?.last_tool_name ? `Using ${live.last_tool_name}` : "Working…")}
              </div>
            )}
          </div>

          {launchNote && (
            <div className="font-mono text-[11px] text-muted-foreground whitespace-pre-wrap break-words">
              {launchNote}
            </div>
          )}

          {resultText && (
            <div className="space-y-1">
              <div className="font-mono text-[11px] font-medium text-muted-foreground">
                {tone === "error" ? "Error" : finished ? "Summary" : "Result"}
              </div>
              {tone === "error" ? (
                <pre className="max-h-72 overflow-auto rounded-md border border-border bg-background p-2.5 font-mono text-xs whitespace-pre-wrap break-words text-destructive">
                  {resultText}
                </pre>
              ) : (
                <div
                  className="hespa-md max-h-72 overflow-auto rounded-md border border-border bg-background px-3 py-2 text-[13px]"
                  dangerouslySetInnerHTML={{ __html: resultHtml }}
                />
              )}
            </div>
          )}
          {finished?.output_file && (
            <div className="truncate font-mono text-[11px] text-muted-foreground" title={finished.output_file}>
              output · {finished.output_file}
            </div>
          )}
        </div>
      )}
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
        <span className="ml-auto shrink-0 font-mono text-[11px] tabular-nums">{duration}</span>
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
        const url = `/deliverables/${encodeURIComponent(file.id)}`;
        const dims = width && height ? `${width}×${height}` : formatBytes(file.size_bytes);
        return (
          <button
            key={file.id}
            type="button"
            onClick={() => setLightbox({ src: url, filename: file.filename })}
            className="group overflow-hidden rounded-md border border-border bg-muted/40 text-left cursor-pointer hover:border-ring/50"
            aria-label={`Open image ${file.filename}`}
          >
            <img
              src={url}
              alt={file.filename}
              loading="lazy"
              className="h-24 max-w-[16rem] object-contain"
            />
            <span className="block px-1.5 py-0.5 font-mono text-[10px] tabular-nums text-muted-foreground group-hover:text-foreground">
              {dims}
            </span>
          </button>
        );
      })}
    </div>
  );
});

/** Engine checklist (TodoWrite / TaskCreate / Codex plan) that updates in place per turn. */
const TaskListCard = React.memo(function TaskListCard({ items }: { items: TaskListItem[] }) {
  const done = items.filter((i) => i.status === "completed").length;
  return (
    <div className="rounded-lg border border-border bg-card/70 px-3 py-2 text-xs">
      <div className="mb-1.5 flex items-center gap-2">
        <ListChecks className="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden />
        <span className="font-medium text-foreground">Tasks</span>
        <span className="ml-auto font-mono text-[11px] tabular-nums text-muted-foreground">
          {done}/{items.length}
        </span>
      </div>
      <ul className="space-y-1">
        {items.map((item, idx) => {
          const label =
            item.status === "in_progress" && item.active_form ? item.active_form : item.content;
          return (
            <li key={idx} className="flex items-start gap-2">
              {item.status === "completed" ? (
                <CheckCircle2 className="mt-px h-3.5 w-3.5 shrink-0 text-emerald-500" aria-hidden />
              ) : item.status === "in_progress" ? (
                <Loader2 className="mt-px h-3.5 w-3.5 shrink-0 animate-spin text-sky-400" aria-hidden />
              ) : (
                <Circle className="mt-px h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden />
              )}
              <span
                className={cn(
                  "min-w-0 break-words",
                  item.status === "completed" && "text-muted-foreground line-through",
                  item.status === "in_progress" && "font-medium text-foreground",
                  item.status === "pending" && "text-foreground/90"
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
        const url = `/deliverables/${encodeURIComponent(f.id)}`;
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
                  className="h-28 w-full object-cover transition-transform hover:scale-[1.02]"
                />
              </button>
              <div className="flex items-center justify-between gap-1 px-2 py-1.5">
                <span className="truncate font-mono text-[11px] text-foreground" title={f.filename}>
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
                  <div className="truncate font-mono text-[11px] text-foreground" title={f.filename}>
                    {f.filename}
                  </div>
                  <div className="font-mono text-[10px] text-muted-foreground">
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
                  <span className="truncate font-mono text-[11px] text-foreground" title={f.filename}>
                    {f.filename}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  {sizeStr && (
                    <span className="font-mono text-[10px] text-muted-foreground">{sizeStr}</span>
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
              <div className="font-mono text-[11px] text-muted-foreground">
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

const AssistantMessage = React.memo(function AssistantMessage({
  text,
  streaming,
}: {
  text: string;
  streaming?: boolean;
}) {
  const [copied, setCopied] = useState(false);
  const renderedHtml = useMemo(() => renderMarkdown(text), [text]);

  const handleCopy = async () => {
    const ok = await copyToClipboard(text);
    if (ok) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    }
  };

  return (
    <div className="group flex flex-col gap-1">
      <div
        className={cn("hespa-md", streaming && "hespa-streaming")}
        dangerouslySetInnerHTML={{ __html: renderedHtml }}
      />
      {!streaming && (
        <div className="touch-visible flex items-center gap-1 opacity-100 transition-opacity sm:opacity-0 sm:group-hover:opacity-100 group-focus-within:opacity-100">
          <button
            type="button"
            onClick={handleCopy}
            className="inline-flex min-h-8 items-center gap-1 rounded-md px-2 py-0.5 font-mono text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer sm:min-h-0"
          >
            {copied ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
            {copied ? "copied" : "copy"}
          </button>
        </div>
      )}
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
    <div className="mx-auto w-full max-w-[780px] px-4 pb-2 sm:px-6">
      <div className="rounded-xl border border-border bg-card p-3 shadow-md space-y-2">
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
            className="hespa-md max-h-56 overflow-y-auto text-[13px]"
            dangerouslySetInnerHTML={{ __html: answerHtml }}
          />
        )}
      </div>
    </div>
  );
});

function PermissionCard({ perm }: { perm: PendingPermission }) {
  const { respondPermission } = useHespa();
  const [reason, setReason] = useState("");
  const edit = isEditTool(perm.tool_name, perm.input);
  const inputObj =
    perm.input && typeof perm.input === "object"
      ? (perm.input as Record<string, unknown>)
      : null;

  return (
    <div className="rounded-xl border border-amber-500/40 bg-card p-3.5 shadow-lg space-y-2.5">
      <div className="flex items-center gap-2">
        <ShieldAlert className="h-4 w-4 text-amber-500 shrink-0" />
        <span className="text-xs font-semibold text-foreground">Permission required</span>
        <Badge variant="warning">{perm.tool_name}</Badge>
      </div>

      {edit && inputObj && typeof inputObj.old_string === "string" ? (
        <DiffBlock oldStr={inputObj.old_string} newStr={inputObj.new_string} />
      ) : (
        (perm.description || perm.input != null) && (
          <pre className="max-h-36 overflow-auto rounded-md border border-border bg-background p-2 font-mono text-xs text-muted-foreground whitespace-pre-wrap">
            {perm.description ||
              (typeof perm.input === "string"
                ? perm.input
                : JSON.stringify(perm.input, null, 2))}
          </pre>
        )
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="success"
          size="sm"
          onClick={() => respondPermission(perm.request_id, { kind: "allow_once" })}
          className="min-h-9 sm:min-h-0"
        >
          Allow once
        </Button>
        <Button
          variant="default"
          size="sm"
          onClick={() => respondPermission(perm.request_id, { kind: "allow_always" })}
          className="min-h-9 sm:min-h-0"
        >
          Allow session
        </Button>
        <Button
          variant="destructive"
          size="sm"
          onClick={() =>
            respondPermission(perm.request_id, {
              kind: "reject",
              reason: reason.trim() || null,
            })
          }
          className="min-h-9 sm:min-h-0"
        >
          Reject
        </Button>
        <Input
          value={reason}
          onChange={(e) => setReason(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              respondPermission(perm.request_id, {
                kind: "reject",
                reason: reason.trim() || null,
              });
            }
          }}
          placeholder="Optional reject reason…"
          className="h-8 min-w-[160px] flex-1 text-xs sm:h-7"
        />
      </div>
    </div>
  );
}

function UserAttachmentRow({ attachments }: { attachments: Attachment[] }) {
  if (!attachments.length) return null;
  return (
    <div className="mb-1.5 flex flex-wrap gap-1.5">
      {attachments.map((att, idx) => {
        const name =
          att.kind === "file"
            ? att.filename
            : att.filename || att.path.split("/").pop() || "image";
        const badge = att.kind === "image" ? "IMG" : fileKindBadge(name, att.media_type);
        const sizeStr = att.size_bytes ? ` · ${formatBytes(att.size_bytes)}` : "";
        return (
          <span
            key={idx}
            className="inline-flex items-center gap-1.5 rounded-md border border-border bg-background/80 px-2 py-0.5 font-mono text-[11px] text-muted-foreground"
          >
            <Badge variant="info" className="px-1 py-0 text-[10px]">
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
    <div className="w-full rounded-xl border border-border bg-card p-4 text-left space-y-2.5">
      <div className="flex items-center justify-between gap-2">
        <span className="text-xs font-semibold text-foreground">Engine Readiness</span>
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
              className="flex flex-col gap-1 rounded-lg border border-border bg-background/70 p-2.5"
            >
              <div className="flex items-center justify-between gap-1.5">
                <span className="text-xs font-medium text-foreground">
                  {engineDisplayName(eng.engine)}
                </span>
                {ready ? (
                  <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
                ) : eng.available ? (
                  <AlertCircle className="h-3.5 w-3.5 shrink-0 text-amber-500" />
                ) : (
                  <XCircle className="h-3.5 w-3.5 shrink-0 text-muted-foreground/60" />
                )}
              </div>
              <div className="font-mono text-[10.5px] text-muted-foreground truncate">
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
        <p className="text-[11px] text-muted-foreground">
          Install at least one official CLI (<code className="font-mono">claude</code>,{" "}
          <code className="font-mono">codex</code>, or <code className="font-mono">agy</code>) and
          sign in with <code className="font-mono">hespa doctor</code>.
        </p>
      )}
    </div>
  );
}

export function Timeline({ onPrefillComposer: _onPrefillComposer }: { onPrefillComposer: (text: string) => void }) {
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
    pendingPermissions,
    btwState,
    setBtwState,
    setCreateBotOpen,
    setActiveView,
    openThreadModal,
    setPaletteOpen,
    setGoalModalOpen,
    setLoopModalOpen,
  } = useHespa();

  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const needsInitialScrollRef = useRef(true);
  const [showJump, setShowJump] = useState(false);

  const activeBot = bots.find((b) => b.id === activeBotId) || null;
  const activeSession =
    activeBot && activeSessionId
      ? (sessionsByBot[activeBot.id] || []).find((s) => s.id === activeSessionId) || null
      : null;
  const activeRoom = activeRoomId ? rooms.find((r) => r.id === activeRoomId) || null : null;
  const currentRoomMsgs = activeRoom ? roomMessages[activeRoom.id] || [] : [];

  const updateJumpVisibility = useCallback(() => {
    const el = scrollerRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    setShowJump(dist > 140);
  }, []);

  const stickToBottomIfNear = useCallback(() => {
    const el = scrollerRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 140;
    if (nearBottom) {
      el.scrollTop = el.scrollHeight;
    }
    updateJumpVisibility();
  }, [updateJumpVisibility]);

  useEffect(() => {
    needsInitialScrollRef.current = true;
    const el = scrollerRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    setShowJump(false);
  }, [activeSessionId, activeRoomId, activeRemote?.sessionId]);

  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    if (needsInitialScrollRef.current && (timelineItems.length > 0 || currentRoomMsgs.length > 0)) {
      el.scrollTop = el.scrollHeight;
      needsInitialScrollRef.current = false;
      setShowJump(false);
      return;
    }
    stickToBottomIfNear();
  }, [timelineItems, currentRoomMsgs.length, stickToBottomIfNear]);

  const isEmptySession =
    !activeRoom &&
    !activeRemote &&
    Boolean(activeBot && activeSession) &&
    timelineItems.length === 0 &&
    !isStreaming;

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scrollerRef}
        onScroll={updateJumpVisibility}
        onClick={handleMarkdownCopyClick}
        className="min-h-0 flex-1 overflow-y-auto px-4 py-6 sm:px-6"
      >
        <div className="mx-auto flex w-full max-w-[780px] flex-col gap-4">
          {/* Room Mode */}
          {activeRoom ? (
            currentRoomMsgs.length === 0 ? (
              <div className="mx-auto mt-16 flex max-w-md flex-col items-center gap-2 text-center">
                <h2 className="text-base font-semibold tracking-tight text-foreground">
                  # {activeRoom.name}
                </h2>
                <p className="text-xs text-muted-foreground">
                  Mention any participating bot with <code className="font-mono">@name</code> to start a multi-bot War-Room turn.
                </p>
              </div>
            ) : (
              currentRoomMsgs.map((m) =>
                m.sender === "user" ? (
                  <div
                    key={m.id}
                    className="self-end max-w-[85%] rounded-2xl rounded-br-sm border border-border bg-secondary px-3.5 py-2.5 text-sm text-foreground"
                  >
                    <div className="whitespace-pre-wrap break-words">{m.text}</div>
                    <div className="mt-1 text-right font-mono text-[11px] text-muted-foreground tabular-nums">
                      {formatTime(m.ts)}
                    </div>
                  </div>
                ) : (
                  <div
                    key={m.id}
                    className="rounded-xl border border-border bg-card p-3.5 space-y-1.5"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-mono text-xs font-semibold text-foreground">
                        @{m.sender}
                      </span>
                      <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                        {formatTime(m.ts)}
                      </span>
                    </div>
                    <AssistantMessage text={m.text} />
                  </div>
                )
              )
            )
          ) : !activeBot && !activeRemote ? (
            /* No bots / guided onboarding with engine readiness */
            <div className="mx-auto mt-12 flex w-full max-w-xl flex-col items-center gap-4 text-center">
              <div className="grid h-10 w-10 place-items-center rounded-xl border border-border bg-card font-mono text-sm font-bold text-foreground">
                H
              </div>
              <div className="space-y-1.5">
                <h2 className="text-base font-semibold tracking-tight text-foreground">
                  {bots.length ? "Select a thread" : "Welcome to Hespa"}
                </h2>
                <p className="text-xs text-muted-foreground">
                  Run official Claude Code, Codex, and Antigravity CLIs untouched with multi-agent Kanban, cognitive memory, and Tailscale streaming.
                </p>
              </div>
              {!bots.length && <EngineReadinessCard engines={engines} />}
              <div className="flex flex-wrap justify-center gap-2 pt-1">
                {!bots.length && (
                  <Button variant="default" size="sm" onClick={() => setCreateBotOpen(true)}>
                    + New Bot
                  </Button>
                )}
                <Button variant="outline" size="sm" onClick={() => setPaletteOpen(true)}>
                  Command Palette (⌘K)
                </Button>
              </div>
            </div>
          ) : isEmptySession && activeBot && activeSession ? (
            /* Empty local session quick actions */
            <div className="mx-auto mt-16 flex max-w-lg flex-col items-center gap-3 text-center">
              <h2 className="text-base font-semibold tracking-tight text-foreground">
                {activeBot.name} / {activeSession.title || "Main"}
              </h2>
              <p className="font-mono text-xs text-muted-foreground break-all">
                {activeSession.worktree_path || activeBot.workspace_path}
              </p>
              <div className="flex flex-wrap justify-center gap-2 pt-2">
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
                  ⌘K Palette
                </Button>
              </div>
            </div>
          ) : (
            /* Standard session / remote live session timeline */
            <>
              {timelineItems.map((item) => {
                if (item.kind === "user") {
                  return (
                    <div
                      key={item.id}
                      className="self-end max-w-[85%] rounded-2xl rounded-br-sm border border-border bg-secondary px-3.5 py-2.5 text-sm text-foreground"
                    >
                      <UserAttachmentRow attachments={item.attachments} />
                      {item.text && (
                        <div className="whitespace-pre-wrap break-words leading-relaxed">
                          {item.text}
                        </div>
                      )}
                      {item.ts && (
                        <div className="mt-1 text-right font-mono text-[11px] text-muted-foreground tabular-nums">
                          {formatTime(item.ts)}
                        </div>
                      )}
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
                  return <AssistantMessage key={item.id} text={item.text} />;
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
                        "rounded-lg border px-3 py-2 text-xs",
                        item.err
                          ? "border-destructive/40 bg-destructive/10 text-destructive"
                          : "border-border bg-muted/50 text-muted-foreground"
                      )}
                    >
                      {item.text}
                    </div>
                  );
                }
                if (item.kind === "goal_divider") {
                  return (
                    <div key={item.id} className="flex items-center gap-3 py-1">
                      <div className="h-px flex-1 bg-border" />
                      <Badge variant="outline">
                        goal · {item.status} · {item.turns_used}/{item.max_turns}
                        {item.detail ? ` · ${item.detail}` : ""}
                      </Badge>
                      <div className="h-px flex-1 bg-border" />
                    </div>
                  );
                }
                if (item.kind === "loop_divider") {
                  return (
                    <div key={item.id} className="flex items-center gap-3 py-1">
                      <div className="h-px flex-1 bg-border" />
                      <Badge variant="outline">
                        loop · tick {item.tick}/{item.max_ticks > 0 ? item.max_ticks : "∞"}
                        {item.detail ? ` · ${item.detail}` : ""}
                      </Badge>
                      <div className="h-px flex-1 bg-border" />
                    </div>
                  );
                }
                if (item.kind === "compact_divider") {
                  return (
                    <div key={item.id} className="flex items-center gap-3 py-1">
                      <div className="h-px flex-1 bg-border" />
                      <span className="font-mono text-[11px] text-muted-foreground">
                        {contextCompactedLabel(item.trigger, item.pre_tokens, item.post_tokens)}
                      </span>
                      <div className="h-px flex-1 bg-border" />
                    </div>
                  );
                }
                if (item.kind === "turn_meta") {
                  const u = item.usage;
                  const parts: string[] = [];
                  if (u.duration_ms) parts.push(formatDuration(u.duration_ms));
                  if (u.input_tokens || u.output_tokens) {
                    parts.push(
                      `${formatTokens(u.input_tokens)}→${formatTokens(u.output_tokens)} tok`
                    );
                  }
                  if (u.cache_read_tokens) parts.push(`cache ${formatTokens(u.cache_read_tokens)}`);
                  if (u.cost_usd) parts.push(`$${u.cost_usd.toFixed(4)}`);
                  if (!parts.length) return null;
                  return (
                    <div
                      key={item.id}
                      className="font-mono text-[11px] text-muted-foreground tabular-nums"
                    >
                      {parts.join(" · ")}
                    </div>
                  );
                }
                return null;
              })}

              <LiveStreamTail onGrow={stickToBottomIfNear} />
            </>
          )}
        </div>
      </div>

      {/* Floating Jump-to-Latest Button */}
      {showJump && (
        <button
          type="button"
          onClick={() => {
            scrollerRef.current?.scrollTo({
              top: scrollerRef.current.scrollHeight,
              behavior: "smooth",
            });
          }}
          className="absolute bottom-3 left-1/2 z-20 inline-flex min-h-9 -translate-x-1/2 items-center gap-1.5 rounded-full border border-border bg-popover px-3.5 py-1 text-xs font-medium text-foreground shadow-lg hover:bg-accent cursor-pointer sm:min-h-0"
        >
          <ArrowDown className="h-3.5 w-3.5" />
          Latest
        </button>
      )}

      {/* /btw Side-Question Panel */}
      {btwState && <BtwPanel btwState={btwState} onDismiss={() => setBtwState(null)} />}

      {/* Permission Request Stack */}
      {pendingPermissions.length > 0 && (
        <div className="mx-auto w-full max-w-[780px] space-y-2 px-4 pb-2 sm:px-6">
          {pendingPermissions.map((p) => (
            <PermissionCard key={p.request_id} perm={p} />
          ))}
        </div>
      )}
    </div>
  );
}
