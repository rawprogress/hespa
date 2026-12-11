/* eslint-disable react-refresh/only-export-components -- helpers shared with the composer and timeline live next to the dialog */
import { useEffect, useState } from "react";
import { AlertTriangle, Ban, Check, CircleDashed, Loader2, X } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { formatTokens } from "@/lib/format";
import { useBackgroundTasks } from "@/lib/store";
import {
  countRunningTasks,
  describeTaskCounts,
  formatTaskDuration,
  plainLine,
  taskStatusTone,
  taskTypeLabel,
  type FinishedTask,
  type LiveTask,
  type SessionTasksState,
  type TaskStatusTone,
} from "@/lib/tasks";
import { cn } from "@/lib/utils";

/** Re-renders every second while `active`, for live elapsed times. */
export function useNowTicker(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [active]);
  return now;
}

/** Text color for a task status label: destructive for failures, muted amber for `lost`. */
export function statusTextClass(tone: TaskStatusTone | "unknown"): string {
  if (tone === "error") return "text-destructive";
  if (tone === "warning") return "text-amber-600 dark:text-amber-400";
  return "text-muted-foreground";
}

export function TaskStatusIcon({
  tone,
  className,
}: {
  tone: TaskStatusTone | "unknown";
  className?: string;
}) {
  const base = cn("h-3.5 w-3.5 shrink-0", className);
  if (tone === "running") return <Loader2 className={cn(base, "animate-spin text-sky-400")} />;
  if (tone === "success") return <Check className={cn(base, "text-emerald-500")} />;
  if (tone === "error") return <X className={cn(base, "text-destructive")} />;
  if (tone === "warning") {
    return <AlertTriangle className={cn(base, "text-amber-600 dark:text-amber-400")} />;
  }
  if (tone === "unknown") return <CircleDashed className={cn(base, "text-muted-foreground")} />;
  return <Ban className={cn(base, "text-muted-foreground")} />;
}

function taskTitle(taskType: string, subagentType: string | null): string {
  const label = taskTypeLabel(taskType);
  return subagentType ? `${label} · ${subagentType}` : label;
}

function RunningTaskRow({ task, now }: { task: LiveTask; now: number }) {
  const elapsed =
    task.started_at_ms != null ? now - task.started_at_ms : (task.usage?.duration_ms ?? null);
  const meta: string[] = [];
  if (task.last_tool_name) meta.push(task.last_tool_name);
  if (task.usage?.tool_uses) {
    meta.push(`${task.usage.tool_uses} ${task.usage.tool_uses === 1 ? "tool" : "tools"}`);
  }
  if (task.usage?.total_tokens) meta.push(`${formatTokens(task.usage.total_tokens)} tok`);
  return (
    <li className="flex items-start gap-2.5 px-3 py-2">
      <TaskStatusIcon tone={task.confirmed ? "running" : "unknown"} className="mt-0.5" />
      <div className="min-w-0 flex-1 space-y-0.5">
        <div className="flex items-center justify-between gap-2">
          <span className="truncate text-xs font-medium text-foreground">
            {taskTitle(task.task_type, task.subagent_type)}
          </span>
          <span className="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
            {task.confirmed ? formatTaskDuration(elapsed) : "status unknown"}
          </span>
        </div>
        {task.description && (
          <div className="truncate text-xs text-muted-foreground" title={task.description}>
            {task.description}
          </div>
        )}
        {(task.activity || meta.length > 0) && (
          <div className="truncate font-mono text-[11px] text-muted-foreground/80">
            {[task.activity, ...meta].filter(Boolean).join(" · ")}
          </div>
        )}
      </div>
    </li>
  );
}

function FinishedTaskRow({ task }: { task: FinishedTask }) {
  const tone = taskStatusTone(task.status);
  const duration =
    task.usage?.duration_ms ??
    (task.started_at_ms != null && task.finished_at_ms != null
      ? task.finished_at_ms - task.started_at_ms
      : null);
  const meta: string[] = [task.status];
  const dur = formatTaskDuration(duration);
  if (dur) meta.push(dur);
  if (task.usage?.total_tokens) meta.push(`${formatTokens(task.usage.total_tokens)} tok`);
  return (
    <li className="flex items-start gap-2.5 px-3 py-2">
      <TaskStatusIcon tone={tone} className="mt-0.5" />
      <div className="min-w-0 flex-1 space-y-0.5">
        <div className="flex items-center justify-between gap-2">
          <span className="truncate text-xs font-medium text-foreground">
            {task.task_type ? taskTitle(task.task_type, task.subagent_type) : "Task"}
          </span>
          <span
            className={cn(
              "shrink-0 font-mono text-[11px] tabular-nums",
              statusTextClass(tone)
            )}
          >
            {meta.join(" · ")}
          </span>
        </div>
        {task.description && (
          <div className="truncate text-xs text-muted-foreground" title={task.description}>
            {task.description}
          </div>
        )}
        {task.summary && (
          <div
            className={cn(
              "line-clamp-2 text-[11.5px] break-words",
              tone === "error" ? "text-destructive" : "text-muted-foreground/80"
            )}
          >
            {plainLine(task.summary)}
          </div>
        )}
      </div>
    </li>
  );
}

/** Shared list used by the composer chip popover and the `/tasks` dialog. */
export function BackgroundTaskList({
  tasks,
  className,
}: {
  tasks: SessionTasksState;
  className?: string;
}) {
  const hasRunning = tasks.running.some((t) => t.confirmed);
  const now = useNowTicker(hasRunning);
  const counts = countRunningTasks(tasks);
  const showLegacy = tasks.running.length === 0 && tasks.legacyActiveCount > 0;

  if (!tasks.running.length && !tasks.finished.length && !showLegacy) {
    return (
      <div className={cn("px-3 py-6 text-center text-xs text-muted-foreground", className)}>
        No subagents or background tasks in this session yet.
      </div>
    );
  }

  return (
    <div className={cn("divide-y divide-border", className)}>
      {(tasks.running.length > 0 || showLegacy) && (
        <section aria-label="Running tasks">
          <div className="flex items-center justify-between px-3 pt-2 pb-1 text-[11px] font-medium text-muted-foreground">
            <span>Running</span>
            <span className="font-mono tabular-nums">{counts.total}</span>
          </div>
          {showLegacy ? (
            <div className="px-3 pb-2 text-xs text-muted-foreground">
              {tasks.legacyActiveCount} background{" "}
              {tasks.legacyActiveCount === 1 ? "task" : "tasks"} running (details not reported by
              this engine version).
            </div>
          ) : (
            <ul>
              {tasks.running.map((t) => (
                <RunningTaskRow key={t.task_id} task={t} now={now} />
              ))}
            </ul>
          )}
        </section>
      )}
      {tasks.finished.length > 0 && (
        <section aria-label="Recently finished tasks">
          <div className="px-3 pt-2 pb-1 text-[11px] font-medium text-muted-foreground">
            Recently finished
          </div>
          <ul>
            {tasks.finished.map((t) => (
              <FinishedTaskRow key={t.task_id} task={t} />
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}

/** Compact composer chip ("2 subagents · 1 background") with a popover task list. */
export function BackgroundTasksChip() {
  const { tasks } = useBackgroundTasks();
  const counts = countRunningTasks(tasks);
  if (counts.total === 0) return null;
  const label = describeTaskCounts(counts);

  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          aria-label={`Background tasks: ${label} running`}
          title="Running subagents & background tasks"
          className="inline-flex h-10 shrink-0 items-center gap-1.5 rounded-full border border-border bg-background px-2.5 font-mono text-[11px] text-muted-foreground transition-colors hover:border-ring/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring cursor-pointer data-[state=open]:bg-accent data-[state=open]:text-foreground sm:h-7"
        >
          <Loader2 className="h-3 w-3 animate-spin text-sky-400" aria-hidden />
          <span className="tabular-nums sm:hidden">{counts.total}</span>
          <span className="hidden tabular-nums sm:inline">{label}</span>
        </button>
      </PopoverTrigger>
      <PopoverContent side="top" align="end" className="w-[22rem]">
        <div className="flex items-center justify-between gap-2 border-b border-border px-3 py-2">
          <span className="text-xs font-semibold text-foreground">Background tasks</span>
          <Badge variant="info">{label}</Badge>
        </div>
        <BackgroundTaskList tasks={tasks} className="max-h-80 overflow-y-auto" />
      </PopoverContent>
    </Popover>
  );
}

/** Full task list for the `/tasks` slash command and the Command Palette entry. */
export function BackgroundTasksDialog() {
  const { tasks, tasksDialogOpen, setTasksDialogOpen } = useBackgroundTasks();
  const counts = countRunningTasks(tasks);
  return (
    <Dialog open={tasksDialogOpen} onOpenChange={setTasksDialogOpen}>
      <DialogContent className="max-w-lg gap-3">
        <DialogHeader>
          <DialogTitle>Background tasks</DialogTitle>
          <DialogDescription>
            {counts.total > 0
              ? `${describeTaskCounts(counts)} running in this session.`
              : "Subagents and background commands of this session."}
          </DialogDescription>
        </DialogHeader>
        <BackgroundTaskList
          tasks={tasks}
          className="max-h-[60dvh] overflow-y-auto rounded-lg border border-border bg-background/60"
        />
      </DialogContent>
    </Dialog>
  );
}
