import { type ReactNode, useMemo, useState } from "react";
import {
  ArrowUpRight,
  Check,
  CheckCircle2,
  ExternalLink,
  Loader2,
  Pause,
  PauseCircle,
  Play,
  RefreshCw,
  Send,
  Square,
  X,
} from "lucide-react";
import { PromptCard, type PromptResponder } from "@/components/PromptCards";
import { Badge, type BadgeProps } from "@/components/ui/badge";
import { Button, type ButtonProps } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  NEEDS_YOU_ACTION_LABELS,
  NEEDS_YOU_KIND_LABELS,
  compactAge,
  compactDuration,
  missionTotal,
  needsYouKey,
  shippingChecksLabel,
  shippingCiRound,
  needsYouOrigin,
  useCockpit,
  useNow,
} from "@/lib/cockpit";
import {
  contextPercent,
  formatDateTime,
  parkStatusLine,
  parkWaitingLabel,
  shortEngine,
} from "@/lib/format";
import { useHespa } from "@/lib/store";
import type {
  MissionBackgroundTask,
  MissionGoal,
  MissionJobRun,
  MissionKanbanTask,
  MissionLoop,
  MissionParked,
  MissionShipping,
  MissionTurn,
  NeedsYouAction,
  NeedsYouActionKind,
  NeedsYouItem,
  NeedsYouUrgency,
  PermissionBehavior,
} from "@/lib/types";
import { cn } from "@/lib/utils";
import { CiBadge } from "./KanbanShip";

/** Touch-friendly height on phones, compact on desktop. */
const ACTION = "min-h-9 sm:min-h-0";

// ── Shared helpers ─────────────────────────────────────────────────────────────

/** Opens a local session by id, resolving its bot from the loaded session lists. */
function useOpenSession() {
  const { sessionsByBot, selectSession, showToast } = useHespa();
  return (sessionId: string, botId?: string | null) => {
    for (const [bid, list] of Object.entries(sessionsByBot)) {
      if (list.some((s) => s.id === sessionId)) {
        selectSession(bid, sessionId);
        return;
      }
    }
    if (botId) {
      selectSession(botId, sessionId);
      return;
    }
    showToast("Session is not available on this device", false);
  };
}

function useOpenKanbanTask() {
  const { setActiveView, sendFrame } = useHespa();
  return (taskId: string) => {
    setActiveView("kanban");
    sendFrame({ type: "get_kanban_task", task_id: taskId }, { silent: true });
  };
}

/** Board of an epic-plan item (`plan:<board>`). */
function planBoard(item: NeedsYouItem): string | null {
  return item.kind === "kanban_plan" && item.id.startsWith("plan:") ? item.id.slice(5) : null;
}

function useOpenKanbanBoard() {
  const { setActiveView, switchKanbanBoard } = useHespa();
  return (board: string) => {
    setActiveView("kanban");
    switchKanbanBoard(board);
  };
}

function ViewHeader({
  summary,
  onRefresh,
  children,
}: {
  summary: ReactNode;
  onRefresh: () => void;
  children?: ReactNode;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3 sm:px-6">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <span className="font-mono text-xs text-muted-foreground tabular-nums">{summary}</span>
        {children}
      </div>
      <Button variant="outline" size="sm" onClick={onRefresh} className={ACTION}>
        <RefreshCw className="h-3.5 w-3.5" />
        Refresh
      </Button>
    </div>
  );
}

function EmptyState({ title, hint }: { title: string; hint: string }) {
  return (
    <div className="flex flex-col items-center gap-2 py-20 text-center">
      <CheckCircle2 className="h-6 w-6 text-muted-foreground/60" />
      <p className="text-sm font-medium text-foreground">{title}</p>
      <p className="max-w-xs text-xs text-muted-foreground">{hint}</p>
    </div>
  );
}

function LoadingState() {
  return (
    <div className="flex items-center justify-center gap-2 py-20 text-xs text-muted-foreground">
      <Loader2 className="h-3.5 w-3.5 animate-spin" />
      Loading…
    </div>
  );
}

function SectionHeading({ label, count }: { label: string; count: number }) {
  return (
    <h2 className="flex items-center gap-2 px-0.5 text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
      {label}
      <span className="font-mono tabular-nums text-muted-foreground/70">{count}</span>
    </h2>
  );
}

// ── Needs You ──────────────────────────────────────────────────────────────────

const URGENCY_SECTIONS: { urgency: NeedsYouUrgency; label: string }[] = [
  { urgency: "high", label: "Blocking an agent" },
  { urgency: "normal", label: "Needs attention" },
  { urgency: "low", label: "When you have time" },
];

function kindBadgeVariant(item: NeedsYouItem): BadgeProps["variant"] {
  if (item.urgency === "high") return "warning";
  if (item.kind === "gate_failed" || item.kind === "job_failed" || item.kind === "dead_letter") {
    return "destructive";
  }
  if (item.kind === "run_stalled" || item.kind === "resume_exhausted") return "warning";
  return "secondary";
}

/** Maps a prompt card's answer to the Needs-You action of the item. */
function promptResponder(
  item: NeedsYouItem,
  act: (item: NeedsYouItem, action: NeedsYouAction) => void
): PromptResponder {
  const plan = item.kind === "plan_review";
  return {
    respond: (b: PermissionBehavior) => {
      if (b.kind === "allow_once") {
        act(item, plan ? { kind: "approve" } : { kind: "allow" });
      } else if (b.kind === "allow_always") {
        act(item, plan ? { kind: "approve", auto_accept: true } : { kind: "allow_always" });
      } else {
        const reason = b.reason?.trim() || undefined;
        act(item, plan ? { kind: "reject", reason } : { kind: "deny", reason });
      }
    },
    answer: (answers) => act(item, { kind: "answer", answers }),
  };
}

export function NeedsYouView() {
  const { needsYou, refreshNeedsYou } = useCockpit();
  const now = useNow(1000);

  const sections = useMemo(() => {
    const items = needsYou?.items ?? [];
    return URGENCY_SECTIONS.map((s) => ({
      ...s,
      items: items.filter((i) => i.urgency === s.urgency),
    })).filter((s) => s.items.length > 0);
  }, [needsYou]);

  const total = needsYou?.items.length ?? 0;
  const urgent = needsYou?.items.filter((i) => i.urgency === "high").length ?? 0;
  const hosts = needsYou?.hosts ?? [];

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <ViewHeader
        summary={
          <>
            {total} waiting
            {urgent > 0 && <span className="text-amber-600 dark:text-amber-400"> · {urgent} urgent</span>}
          </>
        }
        onRefresh={() => refreshNeedsYou(true)}
      >
        {hosts.map((h) => (
          <Badge
            key={h.name}
            variant={h.connected ? "outline" : "destructive"}
            title={h.connected ? `${h.name}: ${h.count} waiting` : h.error || "Unreachable"}
            className="max-w-[16rem]"
          >
            <span
              className={cn(
                "h-1.5 w-1.5 shrink-0 rounded-full",
                h.connected ? "bg-emerald-500" : "bg-destructive"
              )}
            />
            <span className="truncate">{h.name}</span>
            <span className="opacity-75">{h.connected ? h.count : "unreachable"}</span>
          </Badge>
        ))}
      </ViewHeader>

      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-4 sm:px-6 sm:py-5">
        <div className="mx-auto max-w-3xl space-y-6">
          {!needsYou ? (
            <LoadingState />
          ) : total === 0 ? (
            <EmptyState
              title="Nothing needs you"
              hint="Permission prompts, questions, plan reviews, blocked cards and failed runs from every bot show up here."
            />
          ) : (
            sections.map((s) => (
              <section key={s.urgency} className="space-y-2" aria-label={s.label}>
                <SectionHeading label={s.label} count={s.items.length} />
                {s.items.map((item) => (
                  <NeedsYouRow key={needsYouKey(item)} item={item} now={now} />
                ))}
              </section>
            ))
          )}
          {needsYou && needsYou.truncated > 0 && (
            <p className="text-center text-[11px] text-muted-foreground">
              {needsYou.truncated} more {needsYou.truncated === 1 ? "item" : "items"} not shown
            </p>
          )}
        </div>
      </div>
    </div>
  );
}

function NeedsYouMeta({ item, now }: { item: NeedsYouItem; now: number }) {
  const openSession = useOpenSession();
  const openTask = useOpenKanbanTask();
  const openBoard = useOpenKanbanBoard();
  const local = !item.host;
  const board = planBoard(item);
  const age = compactAge(now, item.created_at);
  const origin = needsYouOrigin(item);
  const session = item.session_title?.trim();

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
      <Badge variant={kindBadgeVariant(item)}>{NEEDS_YOU_KIND_LABELS[item.kind] ?? item.kind}</Badge>
      <span className="min-w-0 truncate">
        <span className="font-mono">{origin}</span>
        {session && <span> · {session}</span>}
      </span>
      {age && (
        <span
          className="font-mono tabular-nums text-muted-foreground/80"
          title={`Waiting since ${formatDateTime(item.created_at)}`}
        >
          {age}
        </span>
      )}
      <span className="ml-auto flex items-center gap-1">
        {local && item.session_id && (
          <Button
            variant="ghost"
            size="xs"
            className={ACTION}
            onClick={() => openSession(item.session_id as string, item.bot_id)}
          >
            Open
            <ArrowUpRight className="h-3 w-3" />
          </Button>
        )}
        {local && board && (
          <Button variant="ghost" size="xs" className={ACTION} onClick={() => openBoard(board)}>
            Open board
            <ArrowUpRight className="h-3 w-3" />
          </Button>
        )}
        {local && !item.session_id && item.task_id && (
          <Button
            variant="ghost"
            size="xs"
            className={ACTION}
            onClick={() => openTask(item.task_id as string)}
          >
            Open card
            <ArrowUpRight className="h-3 w-3" />
          </Button>
        )}
        {item.url && (
          <Button variant="ghost" size="xs" className={ACTION} asChild>
            <a href={item.url} target="_blank" rel="noopener noreferrer">
              Pull request
              <ExternalLink className="h-3 w-3" />
            </a>
          </Button>
        )}
      </span>
    </div>
  );
}

function NeedsYouRow({ item, now }: { item: NeedsYouItem; now: number }) {
  const { actNeedsYou } = useCockpit();
  const responder = useMemo(() => promptResponder(item, actNeedsYou), [item, actNeedsYou]);
  const isPrompt =
    item.kind === "permission" || item.kind === "question" || item.kind === "plan_review";

  if (isPrompt && item.permission) {
    return (
      <div className="space-y-1.5">
        <NeedsYouMeta item={item} now={now} />
        <PromptCard perm={item.permission} responder={responder} />
      </div>
    );
  }

  return (
    <article
      className={cn(
        "space-y-2 rounded-xl border bg-card p-3.5",
        item.urgency === "high" ? "border-amber-500/40" : "border-border"
      )}
    >
      <NeedsYouMeta item={item} now={now} />
      <div className="min-w-0 space-y-1">
        <p className="break-words text-sm font-medium text-foreground">{item.title}</p>
        {item.detail && (
          <p className="line-clamp-4 whitespace-pre-wrap break-words text-xs text-muted-foreground">
            {item.detail}
          </p>
        )}
      </div>
      <NeedsYouActions item={item} />
    </article>
  );
}

function actionVariant(kind: NeedsYouActionKind): ButtonProps["variant"] {
  switch (kind) {
    case "allow":
    case "approve":
    case "resume":
      return "success";
    case "allow_always":
      return "default";
    case "deny":
    case "reject":
      return "destructive";
    case "ack":
      return "outline";
    default:
      return "secondary";
  }
}

function simpleAction(kind: NeedsYouActionKind): NeedsYouAction | null {
  switch (kind) {
    case "allow":
      return { kind: "allow" };
    case "allow_always":
      return { kind: "allow_always" };
    case "resume":
      return { kind: "resume" };
    case "ack":
      return { kind: "ack" };
    case "deny":
      return { kind: "deny" };
    case "reject":
      return { kind: "reject" };
    case "approve":
      return { kind: "approve" };
    default:
      return null;
  }
}

function NeedsYouActions({ item }: { item: NeedsYouItem }) {
  const { actNeedsYou } = useCockpit();
  const { confirmAction } = useHespa();
  const [reply, setReply] = useState("");
  // Epic plans: reply = feedback that makes the architect re-plan, reject = discard.
  const plan = item.kind === "kanban_plan";
  const buttons = item.actions.filter((a) => a !== "reply" && a !== "answer");
  const canReply = item.actions.includes("reply");

  const sendReply = () => {
    const message = reply.trim();
    if (!message) return;
    actNeedsYou(item, { kind: "reply", message });
    setReply("");
  };

  if (buttons.length === 0 && !canReply) return null;

  return (
    <div className="space-y-2">
      {canReply && (
        <form
          className="flex items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            sendReply();
          }}
        >
          <Input
            value={reply}
            onChange={(e) => setReply(e.target.value)}
            aria-label="Reply"
            placeholder={plan ? "Feedback for the architect (re-plans)…" : "Reply to unblock…"}
            className="h-9 min-w-0 flex-1 text-[13px] sm:h-8"
          />
          <Button
            type="submit"
            variant="default"
            size="sm"
            disabled={!reply.trim()}
            className={ACTION}
          >
            <Send className="h-3.5 w-3.5" />
            {plan ? "Re-plan" : "Reply"}
          </Button>
        </form>
      )}
      {buttons.length > 0 && (
        <div className="flex flex-wrap items-center gap-2">
          {buttons.map((kind) => {
            const action = simpleAction(kind);
            if (!action) return null;
            return (
              <Button
                key={kind}
                variant={actionVariant(kind)}
                size="sm"
                className={ACTION}
                onClick={() => {
                  if (plan && kind === "reject") {
                    confirmAction({
                      title: "Discard Epic Plan",
                      description:
                        "Delete all planned tasks of this plan? To have the architect re-plan instead, send feedback.",
                      confirmLabel: "Discard Plan",
                      destructive: true,
                      onConfirm: () => actNeedsYou(item, action),
                    });
                    return;
                  }
                  actNeedsYou(item, action);
                }}
              >
                {kind === "ack" && <Check className="h-3.5 w-3.5" />}
                {kind === "resume" && <Play className="h-3.5 w-3.5" />}
                {plan && kind === "reject" ? "Discard" : NEEDS_YOU_ACTION_LABELS[kind] ?? kind}
              </Button>
            );
          })}
        </div>
      )}
    </div>
  );
}

// ── Mission Control ────────────────────────────────────────────────────────────

function Row({
  children,
  actions,
}: {
  children: ReactNode;
  actions?: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-2 rounded-xl border border-border bg-card px-3.5 py-3 sm:flex-row sm:items-center sm:gap-3">
      <div className="min-w-0 flex-1 space-y-1">{children}</div>
      {actions && <div className="flex shrink-0 flex-wrap items-center gap-1.5">{actions}</div>}
    </div>
  );
}

/** Primary line of a row: clickable when the row has a local session. */
function RowTitle({
  children,
  onOpen,
}: {
  children: ReactNode;
  onOpen?: () => void;
}) {
  if (!onOpen) {
    return <p className="truncate text-sm font-medium text-foreground">{children}</p>;
  }
  return (
    <button
      type="button"
      onClick={onOpen}
      title="Open session"
      className="block max-w-full cursor-pointer truncate text-left text-sm font-medium text-foreground hover:underline underline-offset-2"
    >
      {children}
    </button>
  );
}

function RowMeta({ children }: { children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
      {children}
    </div>
  );
}

function Dot() {
  return <span className="text-muted-foreground/50">·</span>;
}

function ProgressBar({ percent, warn }: { percent: number; warn?: boolean }) {
  return (
    <span className="relative inline-block h-1.5 w-16 overflow-hidden rounded-full bg-muted">
      <span
        className={cn(
          "absolute inset-y-0 left-0 rounded-full",
          warn ? "bg-amber-500" : "bg-foreground/60"
        )}
        style={{ width: `${Math.max(0, Math.min(100, percent))}%` }}
      />
    </span>
  );
}

function StopButton({
  label,
  title,
  onClick,
}: {
  label: string;
  title?: string;
  onClick: () => void;
}) {
  return (
    <Button variant="destructive" size="xs" className={ACTION} onClick={onClick} title={title}>
      <Square className="h-3 w-3" />
      {label}
    </Button>
  );
}

export function MissionControlView() {
  const { mission, missionReceivedAt, refreshMission } = useCockpit();
  const now = useNow(1000);
  const total = missionTotal(mission);
  const updated = missionReceivedAt ? compactAge(now, missionReceivedAt) : null;

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <ViewHeader
        summary={
          <>
            {total} running
            {updated && <span className="text-muted-foreground/70"> · updated {updated} ago</span>}
          </>
        }
        onRefresh={refreshMission}
      />
      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-4 sm:px-6 sm:py-5">
        <div className="mx-auto max-w-4xl space-y-6">
          {!mission ? (
            <LoadingState />
          ) : total === 0 ? (
            <EmptyState
              title="Nothing is running"
              hint="Active turns, runs waiting for a rate-limit reset, goals, loops, job runs, Kanban cards and background tasks show up here."
            />
          ) : (
            <>
              {mission.turns.length > 0 && (
                <section className="space-y-2" aria-label="Turns">
                  <SectionHeading label="Turns" count={mission.turns.length} />
                  {mission.turns.map((t) => (
                    <TurnRow key={t.session_id} turn={t} now={now} />
                  ))}
                </section>
              )}
              {mission.waiting.length > 0 && (
                <section className="space-y-2" aria-label="Waiting for rate limit reset">
                  <SectionHeading
                    label="Waiting for rate limit reset"
                    count={mission.waiting.length}
                  />
                  {mission.waiting.map((w) => (
                    <WaitingRow key={w.session_id} waiting={w} />
                  ))}
                </section>
              )}
              {mission.goals.length > 0 && (
                <section className="space-y-2" aria-label="Goals">
                  <SectionHeading label="Goals" count={mission.goals.length} />
                  {mission.goals.map((g) => (
                    <GoalRow key={g.goal.id} goal={g} />
                  ))}
                </section>
              )}
              {mission.loops.length > 0 && (
                <section className="space-y-2" aria-label="Loops">
                  <SectionHeading label="Loops" count={mission.loops.length} />
                  {mission.loops.map((l) => (
                    <LoopRow key={l.session_loop.id} loop={l} now={now} />
                  ))}
                </section>
              )}
              {mission.jobs.length > 0 && (
                <section className="space-y-2" aria-label="Job runs">
                  <SectionHeading label="Job runs" count={mission.jobs.length} />
                  {mission.jobs.map((j) => (
                    <JobRow key={j.run_id} job={j} now={now} />
                  ))}
                </section>
              )}
              {mission.kanban.length > 0 && (
                <section className="space-y-2" aria-label="Kanban in progress">
                  <SectionHeading label="Kanban in progress" count={mission.kanban.length} />
                  {mission.kanban.map((k) => (
                    <KanbanRow key={k.task_id} task={k} now={now} />
                  ))}
                </section>
              )}
              {mission.shipping.length > 0 && (
                <section className="space-y-2" aria-label="Awaiting CI">
                  <SectionHeading label="Awaiting CI" count={mission.shipping.length} />
                  {mission.shipping.map((s) => (
                    <ShippingRow key={s.task_id} row={s} now={now} />
                  ))}
                </section>
              )}
              {mission.background.length > 0 && (
                <section className="space-y-2" aria-label="Background tasks">
                  <SectionHeading label="Background tasks" count={mission.background.length} />
                  {mission.background.map((b) => (
                    <BackgroundRow key={`${b.session_id}:${b.task.task_id}`} bg={b} now={now} />
                  ))}
                </section>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}

function useInterrupt() {
  const { sendFrame } = useHespa();
  const { refreshMission } = useCockpit();
  return (sessionId: string) => {
    if (sendFrame({ type: "interrupt", session_id: sessionId })) refreshMission();
  };
}

function TurnRow({ turn, now }: { turn: MissionTurn; now: number }) {
  const openSession = useOpenSession();
  const interrupt = useInterrupt();
  const runtime = compactAge(now, turn.started_at);
  const pct = contextPercent(turn.context);
  const waiting = turn.status === "waiting_permission";

  return (
    <Row actions={<StopButton label="Interrupt" onClick={() => interrupt(turn.session_id)} />}>
      <div className="flex min-w-0 items-center gap-2">
        {waiting ? (
          <span className="h-2 w-2 shrink-0 rounded-full bg-amber-400" title="Waiting for you" />
        ) : (
          <Loader2 className="h-3 w-3 shrink-0 animate-spin text-sky-400" />
        )}
        <RowTitle onOpen={() => openSession(turn.session_id, turn.bot_id)}>
          {turn.bot_name}
          <span className="font-normal text-muted-foreground"> · {turn.session_title}</span>
        </RowTitle>
      </div>
      <RowMeta>
        <Badge variant="outline">{shortEngine(turn.engine)}</Badge>
        {turn.origin && turn.origin !== "chat" && <Badge variant="secondary">{turn.origin}</Badge>}
        {waiting && <Badge variant="warning">waiting</Badge>}
        <span className="font-mono tabular-nums" title="Runtime">
          {runtime ?? "—"}
        </span>
        <Dot />
        <span className="font-mono tabular-nums">
          {turn.tool_calls} {turn.tool_calls === 1 ? "tool call" : "tool calls"}
        </span>
        {turn.last_tool && (
          <>
            <Dot />
            <span className="max-w-[14rem] truncate font-mono" title="Last tool">
              {turn.last_tool}
            </span>
          </>
        )}
        {turn.queued > 0 && <Badge variant="info">{turn.queued} queued</Badge>}
        {pct !== null && (
          <span className="flex items-center gap-1.5" title="Context window">
            <ProgressBar percent={pct} warn={pct >= 80} />
            <span className="font-mono tabular-nums">{pct}%</span>
          </span>
        )}
      </RowMeta>
    </Row>
  );
}

function GoalRow({ goal }: { goal: MissionGoal }) {
  const { sendFrame, confirmAction } = useHespa();
  const { refreshMission } = useCockpit();
  const openSession = useOpenSession();
  const g = goal.goal;
  const paused = g.status === "paused";
  const pct = g.max_turns > 0 ? Math.round((g.turns_used * 100) / g.max_turns) : 0;
  const act = (kind: "pause" | "resume" | "clear") => {
    if (sendFrame({ type: "goal_action", session_id: g.session_id, action: { kind } })) {
      refreshMission();
    }
  };

  return (
    <Row
      actions={
        <>
          {paused ? (
            <Button variant="outline" size="xs" className={ACTION} onClick={() => act("resume")}>
              <Play className="h-3 w-3" />
              Resume
            </Button>
          ) : (
            <Button variant="outline" size="xs" className={ACTION} onClick={() => act("pause")}>
              <Pause className="h-3 w-3" />
              Pause
            </Button>
          )}
          <Button
            variant="destructive"
            size="xs"
            className={ACTION}
            onClick={() =>
              confirmAction({
                title: "Clear goal",
                description: `Stop pursuing "${g.objective}" in ${goal.session_title}?`,
                confirmLabel: "Clear goal",
                destructive: true,
                onConfirm: () => act("clear"),
              })
            }
          >
            <X className="h-3 w-3" />
            Clear
          </Button>
        </>
      }
    >
      <RowTitle onOpen={() => openSession(g.session_id)}>{g.objective}</RowTitle>
      <RowMeta>
        <Badge variant={paused ? "warning" : "success"}>{g.status}</Badge>
        <span className="truncate">
          {goal.bot_name} · {goal.session_title}
        </span>
        <span className="flex items-center gap-1.5" title="Turns used">
          <ProgressBar percent={pct} warn={pct >= 80} />
          <span className="font-mono tabular-nums">
            {g.turns_used}/{g.max_turns} turns
          </span>
        </span>
      </RowMeta>
      {g.last_gate_summary && (
        <p className="line-clamp-2 font-mono text-[11px] text-muted-foreground/80">
          {g.last_gate_summary}
        </p>
      )}
    </Row>
  );
}

function LoopRow({ loop, now }: { loop: MissionLoop; now: number }) {
  const { sendFrame, confirmAction } = useHespa();
  const { refreshMission } = useCockpit();
  const openSession = useOpenSession();
  const l = loop.session_loop;
  const paused = l.status === "paused";
  const nextAt = Date.parse(l.next_run_at);
  const nextIn = Number.isFinite(nextAt) ? compactDuration((nextAt - now) / 1000) : null;
  const act = (action: "pause" | "resume" | "stop") => {
    if (sendFrame({ type: "loop_action", session_id: l.session_id, action })) refreshMission();
  };

  return (
    <Row
      actions={
        <>
          {paused ? (
            <Button variant="outline" size="xs" className={ACTION} onClick={() => act("resume")}>
              <Play className="h-3 w-3" />
              Resume
            </Button>
          ) : (
            <Button variant="outline" size="xs" className={ACTION} onClick={() => act("pause")}>
              <Pause className="h-3 w-3" />
              Pause
            </Button>
          )}
          <StopButton
            label="Stop"
            onClick={() =>
              confirmAction({
                title: "Stop loop",
                description: `Stop the recurring prompt in ${loop.session_title}?`,
                confirmLabel: "Stop loop",
                destructive: true,
                onConfirm: () => act("stop"),
              })
            }
          />
        </>
      }
    >
      <RowTitle onOpen={() => openSession(l.session_id)}>{l.prompt}</RowTitle>
      <RowMeta>
        <Badge variant={paused ? "warning" : "success"}>{l.status}</Badge>
        <span className="truncate">
          {loop.bot_name} · {loop.session_title}
        </span>
        <span className="font-mono tabular-nums">
          {l.ticks_fired}/{l.max_ticks} ticks
        </span>
        {!paused && nextIn && (
          <>
            <Dot />
            <span className="font-mono tabular-nums" title={formatDateTime(l.next_run_at)}>
              next in {nextIn}
            </span>
          </>
        )}
      </RowMeta>
    </Row>
  );
}

function JobRow({ job, now }: { job: MissionJobRun; now: number }) {
  const openSession = useOpenSession();
  const interrupt = useInterrupt();
  const sid = job.session_id;
  return (
    <Row actions={sid ? <StopButton label="Interrupt" onClick={() => interrupt(sid)} /> : null}>
      <RowTitle onOpen={sid ? () => openSession(sid) : undefined}>{job.job_name}</RowTitle>
      <RowMeta>
        <span>{job.bot_name}</span>
        <Dot />
        <span className="font-mono tabular-nums" title={`Started ${formatDateTime(job.started_at)}`}>
          {compactAge(now, job.started_at) ?? "—"}
        </span>
      </RowMeta>
    </Row>
  );
}

function WaitingRow({ waiting }: { waiting: MissionParked }) {
  const openSession = useOpenSession();
  const openTask = useOpenKanbanTask();
  const { actPark } = useCockpit();
  const { confirmAction } = useHespa();
  const taskId = waiting.task_id;
  const consequence =
    waiting.origin === "kanban"
      ? "The Kanban card is blocked until someone replies."
      : waiting.origin === "goal"
        ? "The goal is paused."
        : waiting.origin === "job"
          ? "The job run is marked failed."
          : "The run stops.";
  return (
    <Row
      actions={
        <>
          {taskId && (
            <Button variant="ghost" size="xs" className={ACTION} onClick={() => openTask(taskId)}>
              Card
              <ArrowUpRight className="h-3 w-3" />
            </Button>
          )}
          <Button
            variant="outline"
            size="xs"
            className={ACTION}
            onClick={() => actPark(waiting.session_id, "resume_now")}
            title="Continue the run now instead of waiting for the reset"
          >
            <Play className="h-3 w-3" />
            Resume now
          </Button>
          <StopButton
            label="Cancel"
            title="Stop waiting for the reset"
            onClick={() =>
              confirmAction({
                title: "Cancel the wait",
                description: `Stop waiting for the rate-limit reset of "${waiting.title}"? ${consequence}`,
                confirmLabel: "Cancel wait",
                destructive: true,
                onConfirm: () => actPark(waiting.session_id, "cancel"),
              })
            }
          />
        </>
      }
    >
      <RowTitle onOpen={() => openSession(waiting.session_id)}>{waiting.title}</RowTitle>
      <RowMeta>
        <Badge variant="warning">
          <PauseCircle className="h-3 w-3" />
          {parkWaitingLabel(waiting.park)}
        </Badge>
        <Badge variant="outline">{waiting.origin}</Badge>
        <span className="truncate" title={parkStatusLine(waiting.park)}>
          {waiting.bot_name} · {waiting.park.reason}
        </span>
      </RowMeta>
    </Row>
  );
}

function KanbanRow({ task, now }: { task: MissionKanbanTask; now: number }) {
  const openSession = useOpenSession();
  const openTask = useOpenKanbanTask();
  const interrupt = useInterrupt();
  const sid = task.session_id;
  return (
    <Row
      actions={
        <>
          <Button
            variant="ghost"
            size="xs"
            className={ACTION}
            onClick={() => openTask(task.task_id)}
          >
            Card
            <ArrowUpRight className="h-3 w-3" />
          </Button>
          {sid && <StopButton label="Interrupt" onClick={() => interrupt(sid)} />}
        </>
      }
    >
      <RowTitle onOpen={sid ? () => openSession(sid) : () => openTask(task.task_id)}>
        {task.title}
      </RowTitle>
      <RowMeta>
        <Badge variant="outline">{task.board || "default"}</Badge>
        {task.bot_name && <span>{task.bot_name}</span>}
        <Dot />
        <span className="font-mono tabular-nums" title={`Updated ${formatDateTime(task.updated_at)}`}>
          updated {compactAge(now, task.updated_at) ?? "—"} ago
        </span>
      </RowMeta>
    </Row>
  );
}

function ShippingRow({ row, now }: { row: MissionShipping; now: number }) {
  const openTask = useOpenKanbanTask();
  const { ship } = row;
  const prLabel = ship.pr_number != null ? `PR #${ship.pr_number}` : "PR";
  const checks = shippingChecksLabel(row);
  return (
    <Row
      actions={
        <>
          {row.pr_url && (
            <Button variant="ghost" size="xs" className={ACTION} asChild>
              <a href={row.pr_url} target="_blank" rel="noopener noreferrer">
                {prLabel}
                <ExternalLink className="h-3 w-3" />
              </a>
            </Button>
          )}
          <Button variant="ghost" size="xs" className={ACTION} onClick={() => openTask(row.task_id)}>
            Card
            <ArrowUpRight className="h-3 w-3" />
          </Button>
        </>
      }
    >
      <RowTitle onOpen={() => openTask(row.task_id)}>{row.title}</RowTitle>
      <RowMeta>
        <CiBadge ci={ship.ci} />
        <Badge variant="outline">CI round {shippingCiRound(row)}</Badge>
        {!row.pr_url && <span className="font-mono">{prLabel}</span>}
        {row.bot_name && <span>{row.bot_name}</span>}
        {checks !== ship.ci && (
          <span className="truncate" title={[...ship.failing_checks, ...ship.pending_checks].join(", ")}>
            {checks}
          </span>
        )}
        <Dot />
        <span
          className="font-mono tabular-nums"
          title={ship.checked_at ? `Checked ${formatDateTime(ship.checked_at)}` : undefined}
        >
          {ship.checked_at ? `checked ${compactAge(now, ship.checked_at) ?? "—"} ago` : "not checked yet"}
        </span>
      </RowMeta>
    </Row>
  );
}

function BackgroundRow({ bg, now }: { bg: MissionBackgroundTask; now: number }) {
  const openSession = useOpenSession();
  const interrupt = useInterrupt();
  const runtime = bg.task.start_time_ms ? compactAge(now, bg.task.start_time_ms) : null;
  return (
    <Row
      actions={
        <StopButton
          label="Interrupt"
          title="Interrupt the session's turn"
          onClick={() => interrupt(bg.session_id)}
        />
      }
    >
      <RowTitle onOpen={() => openSession(bg.session_id)}>
        {bg.task.description || bg.task.task_type}
      </RowTitle>
      <RowMeta>
        <Badge variant="outline">{bg.task.subagent_type || bg.task.task_type}</Badge>
        <span className="truncate">
          {bg.bot_name} · {bg.session_title}
        </span>
        {runtime && (
          <>
            <Dot />
            <span className="font-mono tabular-nums">{runtime}</span>
          </>
        )}
      </RowMeta>
    </Row>
  );
}
