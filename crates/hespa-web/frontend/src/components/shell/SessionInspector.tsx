// The right panel's default content: what the active session runs with (model, effort,
// permissions, workspace), how full its context window is, engine usage, the worktree and
// its checklist, plus the session actions (checkpoints, fork, /goal, /loop, search).

import type { ReactNode } from "react";
import {
  Box,
  CheckCircle2,
  Circle,
  FileDiff,
  Gauge,
  GitBranch,
  GitFork,
  GitMerge,
  Hash,
  History,
  ListChecks,
  Loader2,
  Repeat,
  Search,
  Target,
  Trash2,
} from "lucide-react";
import { BotAvatar } from "@/components/BotAvatar";
import { PanelControls } from "@/components/shell/EdgePanels";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { botEngineTag, compactTokenCount, contextPercent } from "@/lib/format";
import { engineUtilization } from "@/lib/quota";
import { permissionModeInfo } from "@/lib/readiness";
import { useHespa } from "@/lib/store";
import type { TaskListItem } from "@/lib/types";
import { cn } from "@/lib/utils";

function Section({ title, aside, children }: { title: string; aside?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className="border-t border-border px-4 py-3.5 first:border-t-0">
      <div className="mb-2 flex items-center gap-2">
        <h3 className="text-xs font-medium text-subtle-foreground">{title}</h3>
        {aside && <div className="ml-auto text-xs tabular-nums text-subtle-foreground">{aside}</div>}
      </div>
      {children}
    </section>
  );
}

function Row({ label, children, title }: { label: string; children: ReactNode; title?: string }) {
  return (
    <div className="flex min-h-7 items-center gap-3 text-sm">
      <dt className="w-24 shrink-0 text-muted-foreground">{label}</dt>
      <dd className="min-w-0 flex-1 truncate text-right text-foreground" title={title}>
        {children}
      </dd>
    </div>
  );
}

function ContextRing({ pct }: { pct: number }) {
  const r = 15;
  const c = 2 * Math.PI * r;
  return (
    <svg aria-hidden viewBox="0 0 36 36" className="h-9 w-9 shrink-0 -rotate-90">
      <circle cx="18" cy="18" r={r} fill="none" stroke="currentColor" strokeOpacity="0.15" strokeWidth="3" />
      <circle
        cx="18"
        cy="18"
        r={r}
        fill="none"
        stroke="currentColor"
        strokeWidth="3"
        strokeLinecap="round"
        strokeDasharray={`${((c * Math.max(0, Math.min(100, pct))) / 100).toFixed(2)} ${c.toFixed(2)}`}
        className="transition-[stroke-dasharray] duration-700 ease-[var(--ease-out)]"
      />
    </svg>
  );
}

function TaskList({ items }: { items: TaskListItem[] }) {
  return (
    <ul className="space-y-1.5">
      {items.map((item, idx) => {
        const label = item.status === "in_progress" && item.active_form ? item.active_form : item.content;
        return (
          <li key={idx} className="flex items-start gap-2 text-sm">
            {item.status === "completed" ? (
              <CheckCircle2 aria-hidden className="hespa-draw mt-[3px] h-3.5 w-3.5 shrink-0 text-success" />
            ) : item.status === "in_progress" ? (
              <Loader2 aria-hidden className="mt-[3px] h-3.5 w-3.5 shrink-0 animate-spin text-signal" />
            ) : (
              <Circle aria-hidden className="mt-[3px] h-3.5 w-3.5 shrink-0 text-subtle-foreground" />
            )}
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
  );
}

/** The last two segments of a path ("…/ws/claude-dev"); the full path is in the tooltip. */
function pathTail(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length <= 2 ? path : `…/${parts.slice(-2).join("/")}`;
}

const ACTION = "h-9 justify-start gap-2 px-2 text-sm font-normal md:h-8";

export function SessionInspector() {
  const {
    bots,
    sessionsByBot,
    activeBotId,
    activeSessionId,
    activeRoomId,
    rooms,
    activeRemote,
    sessionModel,
    quotaStats,
    rateLimit,
    botSandboxes,
    timelineItems,
    setActiveView,
    openDiffReview,
    openRewindModal,
    openThreadModal,
    setGoalModalOpen,
    setLoopModalOpen,
    setSearchOpen,
    sendFrame,
    confirmAction,
  } = useHespa();

  const activeBot = bots.find((b) => b.id === activeBotId) || null;
  const activeSession =
    activeBot && activeSessionId
      ? (sessionsByBot[activeBot.id] || []).find((s) => s.id === activeSessionId) || null
      : null;
  const activeRoom = activeRoomId ? rooms.find((r) => r.id === activeRoomId) || null : null;
  const sandbox = activeBot ? botSandboxes[activeBot.id] || null : null;

  let utilPct: number | null = engineUtilization(quotaStats, activeBot?.engine);
  if (utilPct == null && typeof rateLimit?.utilization === "number") {
    utilPct = rateLimit.utilization <= 1 ? rateLimit.utilization * 100 : rateLimit.utilization;
  } else if (utilPct == null && typeof quotaStats?.utilization_pct === "number") {
    utilPct = quotaStats.utilization_pct;
  }
  const cost = typeof quotaStats?.total_cost_usd === "number" ? quotaStats.total_cost_usd : null;
  const ctx = activeSession?.context ?? null;
  const ctxPct = contextPercent(ctx);

  let tasks: TaskListItem[] | null = null;
  for (let i = timelineItems.length - 1; i >= 0; i--) {
    const item = timelineItems[i];
    if (item?.kind === "task_list") {
      tasks = item.items;
      break;
    }
  }
  const tasksDone = tasks ? tasks.filter((t) => t.status === "completed").length : 0;

  const requestDiscardWorktree = () => {
    if (!activeSession) return;
    const sid = activeSession.id;
    const label = activeSession.title || "this worktree";
    confirmAction({
      title: "Discard Worktree",
      description: `Permanently discard all uncommitted changes and delete the Git worktree for "${label}"?`,
      confirmLabel: "Discard Worktree",
      destructive: true,
      onConfirm: () => sendFrame({ type: "worktree_action", session_id: sid, action: "discard" }),
    });
  };

  const requestDeleteRoom = () => {
    if (!activeRoom) return;
    const rid = activeRoom.id;
    const name = activeRoom.name;
    confirmAction({
      title: `Delete War-Room #${name}`,
      description: `Remove War-Room "#${name}" and its conversation history?`,
      confirmLabel: "Delete Room",
      destructive: true,
      onConfirm: () => sendFrame({ type: "delete_room", room_id: rid }),
    });
  };

  const title = activeRoom ? "Room" : "Session";

  return (
    <div className="safe-top safe-bottom flex min-h-0 flex-1 flex-col">
      <div className="flex h-12 shrink-0 items-center gap-2 pl-4 pr-2">
        <h2 className="mr-auto truncate text-sm font-semibold text-foreground">{title}</h2>
        <PanelControls side="right" />
      </div>
      <div data-stagger className="min-h-0 flex-1 overflow-y-auto overscroll-contain pb-3">
        {activeRoom ? (
          <>
            <Section title="Room">
              <div className="flex items-center gap-1.5 text-sm font-medium text-foreground">
                <Hash aria-hidden className="h-4 w-4 text-subtle-foreground" />
                <span className="truncate">{activeRoom.name}</span>
              </div>
              <div className="mt-2 flex flex-wrap gap-1">
                {activeRoom.bot_ids.map((bid) => (
                  <Badge key={bid} variant="secondary">
                    @{bots.find((b) => b.id === bid)?.name || "bot"}
                  </Badge>
                ))}
              </div>
            </Section>
            <Section title="Actions">
              <Button variant="ghost" className={cn(ACTION, "w-full hover:text-destructive")} onClick={requestDeleteRoom}>
                <Trash2 className="h-4 w-4" />
                Delete room
              </Button>
            </Section>
          </>
        ) : activeRemote ? (
          <Section title="Remote session">
            <dl>
              <Row label="Host">{activeRemote.hostName}</Row>
              <Row label="Bot">{activeRemote.botName}</Row>
              {activeRemote.sessionTitle && <Row label="Thread">{activeRemote.sessionTitle}</Row>}
            </dl>
          </Section>
        ) : activeBot && activeSession ? (
          <>
            <Section title="Session">
              <div className="mb-2 flex min-w-0 items-center gap-2.5">
                <BotAvatar name={activeBot.name} />
                <div className="min-w-0">
                  <div className="truncate text-sm font-medium text-foreground" translate="no">
                    {activeBot.name}
                  </div>
                  <div className="truncate text-xs text-subtle-foreground">
                    {activeSession.title || (activeSession.kind === "main" ? "Main" : "Thread")} ·{" "}
                    {botEngineTag(activeBot)}
                  </div>
                </div>
              </div>
              <dl>
                <Row label="Model">
                  <span translate="no">{sessionModel || activeBot.model || "Engine default"}</span>
                </Row>
                <Row label="Effort">{activeBot.effort}</Row>
                <Row label="Permissions" title={permissionModeInfo(activeBot.permissions).description}>
                  {permissionModeInfo(activeBot.permissions).label}
                </Row>
                <Row
                  label="Workspace"
                  title={activeSession.worktree_path || activeBot.workspace_path}
                >
                  {activeSession.worktree_path ? (
                    <span className="inline-flex items-center gap-1">
                      <GitBranch aria-hidden className="h-3 w-3" />
                      Worktree
                    </span>
                  ) : (
                    <span className="font-mono text-xs" translate="no">
                      {pathTail(activeBot.workspace_path)}
                    </span>
                  )}
                </Row>
                {sandbox && sandbox.mode !== "off" && (
                  <Row label="Sandbox" title={sandbox.image || undefined}>
                    <span className="inline-flex items-center gap-1">
                      <Box aria-hidden className="h-3 w-3" />
                      {sandbox.mode}
                      {sandbox.network_none ? " · net off" : ""}
                    </span>
                  </Row>
                )}
              </dl>
            </Section>

            <Section title="Context">
              {ctx && ctxPct != null ? (
                <div
                  className={cn(
                    "flex items-center gap-3",
                    ctxPct >= 85 ? "text-destructive" : ctxPct >= 60 ? "text-warning" : "text-signal"
                  )}
                >
                  <ContextRing pct={ctxPct} />
                  <div className="min-w-0 text-sm">
                    <div className="font-medium tabular-nums text-foreground">{ctxPct}% used</div>
                    <div className="text-xs tabular-nums text-subtle-foreground">
                      {compactTokenCount(ctx.used_tokens)} of {compactTokenCount(ctx.window_tokens)} tokens
                    </div>
                  </div>
                </div>
              ) : (
                <p className="text-sm text-subtle-foreground">Shown after the first reply.</p>
              )}
            </Section>

            {(utilPct != null || (cost != null && cost > 0)) && (
              <Section title="Usage">
                <button
                  type="button"
                  onClick={() => setActiveView("quota")}
                  className="hespa-press flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-accent cursor-pointer"
                >
                  <Gauge aria-hidden className="h-4 w-4 text-subtle-foreground" />
                  <span className="flex-1 tabular-nums text-foreground">
                    {[utilPct != null ? `${Math.round(utilPct)}% of engine limit` : null, cost != null && cost > 0 ? `$${cost.toFixed(2)}` : null]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                  <span className="text-xs text-subtle-foreground">Quota</span>
                </button>
              </Section>
            )}

            {activeSession.worktree_path && (
              <Section title="Worktree">
                <div className="grid gap-0.5">
                  <Button variant="ghost" className={ACTION} onClick={() => openDiffReview(activeSession.id)}>
                    <FileDiff className="h-4 w-4" />
                    Review diff & PR
                  </Button>
                  <Button
                    variant="ghost"
                    className={ACTION}
                    onClick={() =>
                      sendFrame({ type: "worktree_action", session_id: activeSession.id, action: "rebase_merge" })
                    }
                  >
                    <GitMerge className="h-4 w-4" />
                    Rebase & merge
                  </Button>
                  <Button variant="ghost" className={cn(ACTION, "hover:text-destructive")} onClick={requestDiscardWorktree}>
                    <Trash2 className="h-4 w-4" />
                    Discard worktree
                  </Button>
                </div>
              </Section>
            )}

            {tasks && tasks.length > 0 && (
              <Section
                title="Tasks"
                aside={
                  <span className="inline-flex items-center gap-1">
                    <ListChecks aria-hidden className="h-3.5 w-3.5" />
                    {tasksDone} of {tasks.length}
                  </span>
                }
              >
                <TaskList items={tasks} />
              </Section>
            )}

            <Section title="Actions">
              <div className="grid gap-0.5">
                <Button variant="ghost" className={ACTION} onClick={openRewindModal}>
                  <History className="h-4 w-4" />
                  Checkpoints & rewind
                </Button>
                <Button variant="ghost" className={ACTION} onClick={() => openThreadModal("fork", false)}>
                  <GitFork className="h-4 w-4" />
                  Fork session
                </Button>
                <Button variant="ghost" className={ACTION} onClick={() => setGoalModalOpen(true)}>
                  <Target className="h-4 w-4" />
                  Configure /goal
                </Button>
                <Button variant="ghost" className={ACTION} onClick={() => setLoopModalOpen(true)}>
                  <Repeat className="h-4 w-4" />
                  Configure /loop
                </Button>
                <Button variant="ghost" className={ACTION} onClick={() => setSearchOpen(true)}>
                  <Search className="h-4 w-4" />
                  Search transcripts
                </Button>
              </div>
            </Section>
          </>
        ) : (
          <p className="px-4 py-6 text-sm text-subtle-foreground">
            Pick a thread to see what it runs with, its context and its tasks.
          </p>
        )}
      </div>
    </div>
  );
}
