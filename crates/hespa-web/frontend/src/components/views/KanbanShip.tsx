/* eslint-disable react-refresh/only-export-components -- exports helpers used by the Kanban view */
import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  Clock,
  Copy,
  ExternalLink,
  GitBranch,
  GitMerge,
  GitPullRequest,
  Layers,
  Loader2,
  MessageSquare,
  RefreshCw,
  Rocket,
  ShieldAlert,
  XCircle,
} from "lucide-react";
import { Badge, type BadgeProps } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect, Textarea } from "@/components/ui/input";
import { formatDateTime, handleMarkdownCopyClick } from "@/lib/format";
import { renderMarkdown } from "@/lib/markdown";
import { feedbackCount, feedbackSummary, openIntegrityFlags } from "@/lib/kanbanShip";
import { useHespa } from "@/lib/store";
import type {
  KanbanBoardSettings,
  KanbanCiState,
  KanbanGateIntegrityMode,
  KanbanMergeState,
  KanbanShipMode,
  KanbanShipState,
  KanbanTask,
} from "@/lib/types";

// ---------------------------------------------------------------------------
// Ship state helpers
// ---------------------------------------------------------------------------

/** Ship state with every field defaulted (older daemons omit `ship`). */
export function shipOf(task: KanbanTask): KanbanShipState {
  const s = task.ship ?? {};
  return {
    pr_number: s.pr_number ?? null,
    base_branch: s.base_branch ?? null,
    head_sha: s.head_sha ?? null,
    ci: s.ci ?? "unknown",
    failing_checks: Array.isArray(s.failing_checks) ? s.failing_checks : [],
    pending_checks: Array.isArray(s.pending_checks) ? s.pending_checks : [],
    fix_dispatched_sha: s.fix_dispatched_sha ?? null,
    ci_fix_rounds: s.ci_fix_rounds ?? 0,
    review_rounds: s.review_rounds ?? 0,
    merge: s.merge ?? "none",
    checked_at: s.checked_at ?? null,
    note: s.note ?? null,
    branch: s.branch ?? null,
    stack_parent: s.stack_parent ?? null,
    stack_fork_sha: s.stack_fork_sha ?? null,
    resolving: s.resolving ?? false,
    conflict_rounds: s.conflict_rounds ?? 0,
    pr_feedback: Array.isArray(s.pr_feedback) ? s.pr_feedback : [],
    pr_feedback_sent: Array.isArray(s.pr_feedback_sent) ? s.pr_feedback_sent : [],
    pr_feedback_sha: s.pr_feedback_sha ?? null,
    pr_feedback_rounds: s.pr_feedback_rounds ?? 0,
    pr_feedback_replied: s.pr_feedback_replied ?? 0,
    integrity_flags: Array.isArray(s.integrity_flags) ? s.integrity_flags : [],
    integrity_accepted: Array.isArray(s.integrity_accepted) ? s.integrity_accepted : [],
    integrity_rounds: s.integrity_rounds ?? 0,
    resume_status: s.resume_status ?? null,
    ci_batch: s.ci_batch ?? null,
  };
}

/** Badge for a running conflict-resolver turn. */
export function ResolvingBadge({ rounds }: { rounds: number }) {
  return (
    <Badge variant="warning" title="A conflict-resolver turn is rebasing this branch">
      <Loader2 className="h-3 w-3 animate-spin" />
      {rounds > 0 ? `Resolving rebase conflict (round ${rounds})` : "Resolving rebase conflict"}
    </Badge>
  );
}

/** Whether the task has been shipped as a pull request. */
export function isShipped(task: KanbanTask, ship: KanbanShipState): boolean {
  return ship.pr_number != null || Boolean(task.pr_url);
}

const CI_META: Record<
  KanbanCiState,
  { label: string; variant: BadgeProps["variant"]; icon: React.ComponentType<{ className?: string }> }
> = {
  unknown: { label: "CI unknown", variant: "outline", icon: Clock },
  pending: { label: "CI pending", variant: "warning", icon: Clock },
  passing: { label: "CI passing", variant: "success", icon: CheckCircle2 },
  failing: { label: "CI failing", variant: "destructive", icon: XCircle },
};

const MERGE_META: Record<KanbanMergeState, { label: string; variant: BadgeProps["variant"] }> = {
  none: { label: "not queued", variant: "outline" },
  queued: { label: "merge queued", variant: "secondary" },
  auto_armed: { label: "auto-merge armed", variant: "info" },
  merged: { label: "merged", variant: "success" },
  failed: { label: "merge failed", variant: "destructive" },
};

export function CiBadge({ ci, className }: { ci: KanbanCiState; className?: string }) {
  const meta = CI_META[ci] ?? CI_META.unknown;
  const Icon = meta.icon;
  return (
    <Badge variant={meta.variant} className={className}>
      <Icon className="h-3 w-3" />
      {meta.label}
    </Badge>
  );
}

export function MergeBadge({ merge }: { merge: KanbanMergeState }) {
  const meta = MERGE_META[merge] ?? MERGE_META.none;
  return (
    <Badge variant={meta.variant}>
      <GitMerge className="h-3 w-3" />
      {meta.label}
    </Badge>
  );
}

function PrLink({ task, ship, className }: { task: KanbanTask; ship: KanbanShipState; className?: string }) {
  const label = ship.pr_number != null ? `PR #${ship.pr_number}` : "PR";
  if (!task.pr_url) {
    return (
      <span className={className ?? "font-mono text-[10.5px] text-muted-foreground"}>{label}</span>
    );
  }
  return (
    <a
      href={task.pr_url}
      target="_blank"
      rel="noopener noreferrer"
      onClick={(e) => e.stopPropagation()}
      className={
        className ??
        "inline-flex items-center gap-1 rounded-md border border-sky-500/30 bg-sky-500/10 px-1.5 py-0.5 font-mono text-[10.5px] text-sky-500 hover:underline"
      }
    >
      {label}
      <ExternalLink className="h-2.5 w-2.5" />
    </a>
  );
}

// ---------------------------------------------------------------------------
// Board card
// ---------------------------------------------------------------------------

/** PR link, CI/merge badges, round counters and failing checks shown on a board card. */
export function ShipCardBadges({ task }: { task: KanbanTask }) {
  const { kanbanTasks } = useHespa();
  const ship = shipOf(task);
  const shipped = isShipped(task, ship);
  const showCi = ship.ci !== "unknown";
  const showMerge = ship.merge !== "none";
  const conflictRounds = ship.conflict_rounds ?? 0;
  const stackParent = ship.stack_parent
    ? kanbanTasks.find((t) => t.id === ship.stack_parent) ?? null
    : null;
  if (
    !shipped &&
    !showCi &&
    !showMerge &&
    ship.review_rounds === 0 &&
    ship.ci_fix_rounds === 0 &&
    !ship.stack_parent &&
    !ship.resolving &&
    conflictRounds === 0 &&
    openIntegrityFlags(ship).length === 0 &&
    feedbackCount(ship) === 0
  ) {
    return null;
  }
  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap items-center gap-1.5">
        {shipped && <PrLink task={task} ship={ship} />}
        {showCi && <CiBadge ci={ship.ci} />}
        {showMerge && <MergeBadge merge={ship.merge} />}
        {ship.review_rounds > 0 && (
          <Badge variant="outline" title="Review rounds (changes requested)">
            <span className="font-mono tabular-nums">review ×{ship.review_rounds}</span>
          </Badge>
        )}
        {ship.ci_fix_rounds > 0 && (
          <Badge variant="outline" title="CI-fix rounds dispatched">
            <span className="font-mono tabular-nums">CI fix ×{ship.ci_fix_rounds}</span>
          </Badge>
        )}
        {ship.stack_parent && (
          <Badge
            variant="outline"
            title={`Stacked on ${stackParent ? stackParent.title : ship.stack_parent}`}
          >
            <Layers className="h-3 w-3" />
            <span className="max-w-[120px] truncate">
              {stackParent ? stackParent.title : ship.stack_parent.slice(0, 6)}
            </span>
          </Badge>
        )}
        {ship.resolving ? (
          <ResolvingBadge rounds={conflictRounds} />
        ) : (
          conflictRounds > 0 && (
            <Badge variant="outline" title="Conflict-resolver rounds dispatched">
              <span className="font-mono tabular-nums">conflict ×{conflictRounds}</span>
            </Badge>
          )
        )}
        {openIntegrityFlags(ship).length > 0 && (
          <Badge variant="warning" title={openIntegrityFlags(ship).join("\n")}>
            <ShieldAlert className="h-3 w-3" />
            Gate integrity
          </Badge>
        )}
        {feedbackCount(ship) > 0 && (
          <Badge variant="outline" title="Pull request review feedback being handled">
            <MessageSquare className="h-3 w-3" />
            <span className="font-mono tabular-nums">feedback ×{feedbackCount(ship)}</span>
          </Badge>
        )}
      </div>
      {ship.ci === "failing" && ship.failing_checks.length > 0 && (
        <div
          className="truncate font-mono text-[10.5px] text-destructive"
          title={ship.failing_checks.join("\n")}
        >
          Failing: {ship.failing_checks.join(", ")}
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Task detail sheet: Ship section
// ---------------------------------------------------------------------------

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="min-w-0 space-y-0.5">
      <div className="text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
        {label}
      </div>
      <div className="min-w-0 truncate text-xs text-foreground">{children}</div>
    </div>
  );
}

/** Whether the detail sheet should render the Ship section for this task. */
export function hasShipSection(task: KanbanTask): boolean {
  const ship = shipOf(task);
  return (
    task.status === "review" ||
    task.status === "awaiting_ci" ||
    task.workspace_mode.kind === "worktree" ||
    isShipped(task, ship) ||
    ship.ci !== "unknown" ||
    ship.merge !== "none" ||
    Boolean(ship.branch) ||
    Boolean(ship.stack_parent) ||
    Boolean(ship.resolving) ||
    (ship.conflict_rounds ?? 0) > 0 ||
    (ship.integrity_flags?.length ?? 0) > 0 ||
    feedbackSummary(ship) !== null ||
    Boolean(ship.ci_batch)
  );
}

export function KanbanShipSection({
  task,
  onOpenTask,
}: {
  task: KanbanTask;
  /** Opens another task's detail (the stack parent). */
  onOpenTask?: (task: KanbanTask) => void;
}) {
  const { sendFrame, confirmAction, showToast, kanbanTasks } = useHespa();
  const ship = shipOf(task);
  const conflictRounds = ship.conflict_rounds ?? 0;
  const stackParent = ship.stack_parent
    ? kanbanTasks.find((t) => t.id === ship.stack_parent) ?? null
    : null;
  const shipped = isShipped(task, ship);
  const [findings, setFindings] = useState("");
  const [summary, setSummary] = useState("");

  const findingLines = findings
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

  const sendVerdict = (verdict: "approve" | "changes") => {
    const sent = sendFrame({
      type: "kanban_review_verdict",
      task_id: task.id,
      verdict,
      findings: findingLines,
      summary: summary.trim() || null,
    });
    if (!sent) return;
    setFindings("");
    setSummary("");
    showToast(
      verdict === "approve" ? "Review approved" : "Changes requested — findings sent to the coder",
      true
    );
  };

  const canShip =
    task.workspace_mode.kind === "worktree" && !shipped && task.status !== "archived";
  const canRecheck = task.status === "awaiting_ci";
  const canMerge =
    shipped && (ship.merge === "none" || ship.merge === "failed") && task.status !== "archived";

  return (
    <div className="space-y-3 rounded-xl border border-border bg-muted/20 p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
          <GitPullRequest className="h-3.5 w-3.5" />
          Ship
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {ship.resolving && <ResolvingBadge rounds={conflictRounds} />}
          {ship.ci !== "unknown" && <CiBadge ci={ship.ci} />}
          {ship.merge !== "none" && <MergeBadge merge={ship.merge} />}
        </div>
      </div>

      {(ship.branch || ship.stack_parent) && (
        <div className="space-y-2">
          {ship.branch && (
            <Field label="Branch">
              <span className="inline-flex max-w-full items-center gap-1 font-mono" title={ship.branch}>
                <GitBranch className="h-3 w-3 shrink-0 text-muted-foreground" />
                <span className="truncate">{ship.branch}</span>
              </span>
            </Field>
          )}
          {ship.stack_parent && (
            <div className="min-w-0 space-y-0.5">
              <div className="text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
                Stacked on
              </div>
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  disabled={!stackParent || !onOpenTask}
                  onClick={() => stackParent && onOpenTask?.(stackParent)}
                  title={
                    stackParent
                      ? "Open the parent task whose unmerged branch this one builds on"
                      : ship.stack_parent
                  }
                  className="inline-flex max-w-full cursor-pointer items-center gap-1.5 rounded-md border border-border bg-secondary/60 px-2 py-1 text-xs text-foreground hover:bg-accent disabled:cursor-default disabled:opacity-60"
                >
                  <Layers className="h-3 w-3 shrink-0 text-muted-foreground" />
                  <span className="truncate">
                    {stackParent ? stackParent.title : ship.stack_parent.slice(0, 8)}
                  </span>
                  {stackParent && (
                    <Badge
                      variant={stackParent.status === "done" ? "success" : "warning"}
                      className="px-1 py-0 text-[10px]"
                    >
                      {stackParent.status}
                    </Badge>
                  )}
                </button>
                {ship.stack_fork_sha && (
                  <span
                    className="font-mono text-[10.5px] text-muted-foreground"
                    title={`Forked from parent commit ${ship.stack_fork_sha}`}
                  >
                    @ {ship.stack_fork_sha.slice(0, 7)}
                  </span>
                )}
              </div>
            </div>
          )}
        </div>
      )}

      {shipped ? (
        <div className="grid grid-cols-2 gap-x-3 gap-y-2.5 sm:grid-cols-3">
          <Field label="Pull request">
            {task.pr_url ? (
              <PrLink
                task={task}
                ship={ship}
                className="inline-flex items-center gap-1 font-mono text-sky-500 hover:underline"
              />
            ) : ship.pr_number != null ? (
              <span className="font-mono">#{ship.pr_number}</span>
            ) : (
              "—"
            )}
          </Field>
          <Field label="Base branch">
            <span className="font-mono">{ship.base_branch || "—"}</span>
          </Field>
          <Field label="Head">
            <span className="font-mono" title={ship.head_sha || undefined}>
              {ship.head_sha ? ship.head_sha.slice(0, 7) : "—"}
            </span>
          </Field>
          <Field label="CI">{ship.ci}</Field>
          <Field label="Merge">{MERGE_META[ship.merge]?.label ?? ship.merge}</Field>
          <Field label="Rounds">
            <span className="font-mono tabular-nums">
              review {ship.review_rounds} · CI fix {ship.ci_fix_rounds}
              {conflictRounds > 0 && ` · conflict ${conflictRounds}`}
            </span>
          </Field>
          {ship.checked_at && (
            <Field label="Checked">{formatDateTime(ship.checked_at)}</Field>
          )}
        </div>
      ) : (
        <p className="text-xs text-muted-foreground">
          Not shipped yet.
          {(ship.review_rounds > 0 || ship.ci_fix_rounds > 0 || conflictRounds > 0) && (
            <span className="font-mono tabular-nums">
              {" "}
              Rounds: review {ship.review_rounds} · CI fix {ship.ci_fix_rounds}
              {conflictRounds > 0 && ` · conflict ${conflictRounds}`}
            </span>
          )}
        </p>
      )}

      {ship.failing_checks.length > 0 && (
        <div className="space-y-1">
          <div className="text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
            Failing checks ({ship.failing_checks.length})
          </div>
          <div className="flex flex-wrap gap-1">
            {ship.failing_checks.map((c) => (
              <Badge key={c} variant="destructive" className="max-w-full">
                <span className="truncate font-mono">{c}</span>
              </Badge>
            ))}
          </div>
        </div>
      )}
      {ship.pending_checks.length > 0 && (
        <div className="space-y-1">
          <div className="text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
            Pending checks ({ship.pending_checks.length})
          </div>
          <div className="flex flex-wrap gap-1">
            {ship.pending_checks.map((c) => (
              <Badge key={c} variant="warning" className="max-w-full">
                <span className="truncate font-mono">{c}</span>
              </Badge>
            ))}
          </div>
        </div>
      )}

      {ship.ci_batch && (
        <div className="space-y-1">
          <div className="text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
            CI failures collected at {ship.ci_batch.head_sha.slice(0, 7)} ({ship.ci_batch.runs.length})
          </div>
          <div className="flex flex-wrap gap-1">
            {ship.ci_batch.runs.map((r) => (
              <Badge
                key={`${r.run_id ?? ""}-${r.name}`}
                variant="destructive"
                className="max-w-full"
                title={r.conclusion}
              >
                <span className="truncate font-mono">{r.name}</span>
              </Badge>
            ))}
          </div>
          <p className="text-[11px] text-muted-foreground">
            One CI-fix turn with the failed job logs follows once the runs of this commit settle.
          </p>
        </div>
      )}

      {(ship.integrity_flags?.length ?? 0) > 0 && (
        <div className="space-y-1.5" data-testid="gate-integrity">
          <div className="flex items-center gap-1.5 text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
            <ShieldAlert className="h-3 w-3" />
            Gate integrity
          </div>
          <ul className="space-y-1">
            {(ship.integrity_flags ?? []).map((flag) => {
              const accepted = (ship.integrity_accepted ?? []).includes(flag);
              return (
                <li key={flag} className="flex min-w-0 items-start gap-1.5 text-xs">
                  <Badge
                    variant={accepted ? "outline" : "warning"}
                    className="shrink-0 px-1.5 py-0 text-[10px]"
                  >
                    {accepted ? "accepted" : "open"}
                  </Badge>
                  <span className="min-w-0 break-words font-mono text-[11px]">{flag}</span>
                </li>
              );
            })}
          </ul>
          {openIntegrityFlags(ship).length > 0 && (
            <p className="text-[11px] text-muted-foreground">
              The diff weakens tests or gates. Approve to accept these findings, or request changes.
            </p>
          )}
        </div>
      )}

      {feedbackSummary(ship) && (
        <div className="space-y-1.5" data-testid="pr-feedback">
          <div className="flex items-center gap-1.5 text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
            <MessageSquare className="h-3 w-3" />
            PR review feedback
          </div>
          <div className="font-mono text-[11px] text-foreground">{feedbackSummary(ship)}</div>
          {[...(ship.pr_feedback ?? []), ...(ship.pr_feedback_sent ?? [])].slice(0, 8).map((f) => (
            <div
              key={`${f.kind}-${f.id}`}
              className="min-w-0 rounded-md border border-border bg-background/80 px-2 py-1.5 text-xs"
            >
              <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
                <span className="font-medium text-foreground">@{f.author}</span>
                <span>{f.kind.replace("_", " ")}</span>
                {f.path && (
                  <span className="truncate font-mono">
                    {f.path}
                    {f.line != null ? `:${f.line}` : ""}
                  </span>
                )}
              </div>
              <div className="mt-0.5 line-clamp-2 break-words">{f.body}</div>
            </div>
          ))}
        </div>
      )}

      {ship.note && (
        <div className="rounded-lg border border-border bg-background/80 px-3 py-2 text-xs leading-relaxed whitespace-pre-wrap break-words text-foreground">
          {ship.note}
        </div>
      )}

      {(canShip || canRecheck || canMerge) && (
        <div className="flex flex-wrap items-center gap-2">
          {canShip && (
            <Button
              variant="default"
              size="sm"
              onClick={() =>
                confirmAction({
                  title: "Ship Pull Request",
                  description: `Push the worktree branch of "${task.title}" and open its pull request now?`,
                  confirmLabel: "Ship PR",
                  onConfirm: () => {
                    if (sendFrame({ type: "ship_kanban_task", task_id: task.id })) {
                      showToast("Shipping pull request…", true);
                    }
                  },
                })
              }
            >
              <Rocket className="h-3.5 w-3.5" />
              Ship PR
            </Button>
          )}
          {canRecheck && (
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                if (sendFrame({ type: "recheck_kanban_ci", task_id: task.id })) {
                  showToast("Rechecking CI…", true);
                }
              }}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              Recheck CI
            </Button>
          )}
          {canMerge && (
            <Button
              variant="outline"
              size="sm"
              onClick={() =>
                confirmAction({
                  title: "Merge Pull Request",
                  description: `Add "${task.title}" to the merge queue? It merges once CI is green.`,
                  confirmLabel: "Merge",
                  onConfirm: () => {
                    if (sendFrame({ type: "merge_kanban_task", task_id: task.id })) {
                      showToast("Added to the merge queue", true);
                    }
                  },
                })
              }
            >
              <GitMerge className="h-3.5 w-3.5" />
              Merge
            </Button>
          )}
        </div>
      )}

      {task.status === "review" && (
        <div className="space-y-2 border-t border-border pt-3">
          <div className="text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
            Review verdict
          </div>
          <Textarea
            rows={3}
            value={findings}
            onChange={(e) => setFindings(e.target.value)}
            placeholder="Findings, one per line (required to request changes)"
            className="bg-background text-xs leading-relaxed"
            aria-label="Review findings, one per line"
          />
          <Input
            value={summary}
            onChange={(e) => setSummary(e.target.value)}
            placeholder="Summary (optional)"
            className="bg-background text-xs"
            aria-label="Review summary"
          />
          <div className="flex flex-wrap items-center justify-end gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={findingLines.length === 0}
              title={findingLines.length === 0 ? "Add at least one finding" : undefined}
              onClick={() => sendVerdict("changes")}
            >
              Request changes
            </Button>
            <Button
              type="button"
              variant="success"
              size="sm"
              onClick={() =>
                confirmAction({
                  title: "Approve Task",
                  description: `Approve "${task.title}"? Depending on the board's ship settings it moves to Done or into the pull request pipeline.`,
                  confirmLabel: "Approve",
                  onConfirm: () => sendVerdict("approve"),
                })
              }
            >
              <Check className="h-3.5 w-3.5" />
              Approve
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Board settings dialog
// ---------------------------------------------------------------------------

type TriState = "inherit" | "on" | "off";

function toTri(v: boolean | null | undefined): TriState {
  return v == null ? "inherit" : v ? "on" : "off";
}

function fromTri(v: TriState): boolean | null {
  return v === "inherit" ? null : v === "on";
}

function parseRounds(raw: string): number | null | "invalid" {
  const t = raw.trim();
  if (!t) return null;
  if (!/^\d+$/.test(t)) return "invalid";
  const n = Number(t);
  return Number.isSafeInteger(n) && n <= 0xffffffff ? n : "invalid";
}

export function BoardSettingsDialog({
  open,
  onOpenChange,
  board,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  board: string;
}) {
  const { kanbanBoardSettings, sendFrame, showToast } = useHespa();
  const current = kanbanBoardSettings[board];

  const [ship, setShip] = useState<"inherit" | KanbanShipMode>("inherit");
  const [autoMerge, setAutoMerge] = useState<TriState>("inherit");
  const [draft, setDraft] = useState<TriState>("inherit");
  const [labels, setLabels] = useState("");
  const [maxReview, setMaxReview] = useState("");
  const [maxCi, setMaxCi] = useState("");
  const [autoApprovePlan, setAutoApprovePlan] = useState<TriState>("inherit");
  const [maxConflict, setMaxConflict] = useState("");
  const [integrity, setIntegrity] = useState<"inherit" | KanbanGateIntegrityMode>("inherit");
  const [loaded, setLoaded] = useState(false);
  const [saving, setSaving] = useState(false);
  const savingFromRef = useRef<KanbanBoardSettings | undefined>(undefined);

  const hydrate = (s: KanbanBoardSettings | undefined) => {
    setShip(s?.ship ?? "inherit");
    setAutoMerge(toTri(s?.auto_merge));
    setDraft(toTri(s?.draft));
    setLabels(s?.labels?.join(", ") ?? "");
    setMaxReview(s?.max_review_rounds != null ? String(s.max_review_rounds) : "");
    setMaxCi(s?.max_ci_fix_rounds != null ? String(s.max_ci_fix_rounds) : "");
    setAutoApprovePlan(toTri(s?.auto_approve_plan));
    setMaxConflict(s?.max_conflict_rounds != null ? String(s.max_conflict_rounds) : "");
    setIntegrity(s?.gate_integrity ?? "inherit");
  };

  // Request fresh settings whenever the dialog opens (or the board changes while open).
  useEffect(() => {
    if (!open) return;
    setLoaded(false);
    setSaving(false);
    hydrate(undefined);
    sendFrame({ type: "get_kanban_board_settings", board });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, board]);

  // Hydrate once from the first reply; close after a save is acknowledged.
  useEffect(() => {
    if (!open || !current) return;
    if (saving) {
      if (current !== savingFromRef.current) {
        setSaving(false);
        showToast(`Ship settings saved for board "${board}"`, true);
        onOpenChange(false);
      }
      return;
    }
    if (!loaded) {
      hydrate(current);
      setLoaded(true);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, current]);

  const handleSave = (e: React.FormEvent) => {
    e.preventDefault();
    const review = parseRounds(maxReview);
    const ci = parseRounds(maxCi);
    const conflict = parseRounds(maxConflict);
    if (review === "invalid" || ci === "invalid" || conflict === "invalid") {
      showToast("Round limits must be whole numbers ≥ 0 (blank = inherit)", false);
      return;
    }
    const labelList = labels
      .split(",")
      .map((l) => l.trim())
      .filter(Boolean);
    const settings: KanbanBoardSettings = {
      board,
      ship: ship === "inherit" ? null : ship,
      auto_merge: fromTri(autoMerge),
      draft: fromTri(draft),
      labels: labelList.length > 0 ? labelList : null,
      max_review_rounds: review,
      max_ci_fix_rounds: ci,
      auto_approve_plan: fromTri(autoApprovePlan),
      max_conflict_rounds: conflict,
      gate_integrity: integrity === "inherit" ? null : integrity,
    };
    savingFromRef.current = current;
    if (sendFrame({ type: "set_kanban_board_settings", settings })) {
      setSaving(true);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Board Ship Settings</DialogTitle>
          <DialogDescription>
            Overrides for board <span className="font-mono text-foreground">{board}</span>.
            &quot;Inherit&quot; falls back to the repository&apos;s{" "}
            <code className="font-mono">.hespa.toml</code>, then to the defaults.
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={handleSave} className="space-y-3.5">
          {!loaded && (
            <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              Loading current settings…
            </div>
          )}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="board-ship-mode">
                Ship
              </label>
              <NativeSelect
                id="board-ship-mode"
                value={ship}
                onChange={(e) => setShip(e.target.value as "inherit" | KanbanShipMode)}
              >
                <option value="inherit">Inherit</option>
                <option value="pr">Pull request</option>
                <option value="none">None</option>
              </NativeSelect>
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="board-auto-merge">
                Auto-merge
              </label>
              <NativeSelect
                id="board-auto-merge"
                value={autoMerge}
                onChange={(e) => setAutoMerge(e.target.value as TriState)}
              >
                <option value="inherit">Inherit</option>
                <option value="on">On</option>
                <option value="off">Off</option>
              </NativeSelect>
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="board-draft">
                Draft PRs
              </label>
              <NativeSelect
                id="board-draft"
                value={draft}
                onChange={(e) => setDraft(e.target.value as TriState)}
              >
                <option value="inherit">Inherit</option>
                <option value="on">On</option>
                <option value="off">Off</option>
              </NativeSelect>
            </div>
          </div>
          <div className="space-y-1">
            <label className="text-xs font-medium" htmlFor="board-labels">
              PR labels
            </label>
            <Input
              id="board-labels"
              value={labels}
              onChange={(e) => setLabels(e.target.value)}
              className="font-mono text-xs"
              placeholder="comma separated, blank = inherit"
            />
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="board-max-review">
                Max review rounds
              </label>
              <Input
                id="board-max-review"
                inputMode="numeric"
                value={maxReview}
                onChange={(e) => setMaxReview(e.target.value)}
                className="font-mono text-xs"
                placeholder="inherit"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="board-max-ci">
                Max CI-fix rounds
              </label>
              <Input
                id="board-max-ci"
                inputMode="numeric"
                value={maxCi}
                onChange={(e) => setMaxCi(e.target.value)}
                className="font-mono text-xs"
                placeholder="inherit"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium" htmlFor="board-max-conflict">
                Max conflict rounds
              </label>
              <Input
                id="board-max-conflict"
                inputMode="numeric"
                value={maxConflict}
                onChange={(e) => setMaxConflict(e.target.value)}
                className="font-mono text-xs"
                placeholder="inherit (2)"
              />
            </div>
          </div>
          <p className="text-[11px] text-muted-foreground">
            Round limits: blank inherits, 0 never escalates to a human.
          </p>
          <div className="space-y-1">
            <label className="text-xs font-medium" htmlFor="board-auto-approve-plan">
              Auto-approve plans
            </label>
            <NativeSelect
              id="board-auto-approve-plan"
              value={autoApprovePlan}
              onChange={(e) => setAutoApprovePlan(e.target.value as TriState)}
              className="sm:w-1/3"
            >
              <option value="inherit">Inherit</option>
              <option value="on">On</option>
              <option value="off">Off</option>
            </NativeSelect>
            <p className="text-[11px] text-muted-foreground">
              On: epic plans start right away instead of waiting in Planned for approval.
            </p>
          </div>
          <div className="space-y-1">
            <label className="text-xs font-medium" htmlFor="board-gate-integrity">
              Gate integrity
            </label>
            <NativeSelect
              id="board-gate-integrity"
              value={integrity}
              onChange={(e) =>
                setIntegrity(e.target.value as "inherit" | KanbanGateIntegrityMode)
              }
              className="sm:w-1/3"
            >
              <option value="inherit">Inherit</option>
              <option value="flag">Flag (wait for you)</option>
              <option value="fail">Fail (back to the coder)</option>
              <option value="off">Off</option>
            </NativeSelect>
            <p className="text-[11px] text-muted-foreground">
              Deleted tests, new skip markers or changed gate/CI configuration in a task&apos;s diff.
            </p>
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" variant="default" disabled={saving}>
              {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              Save
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

// ---------------------------------------------------------------------------
// Epic report dialog
// ---------------------------------------------------------------------------

export function EpicReportDialog({
  open,
  onOpenChange,
  board,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** `null` = all boards. */
  board: string | null;
}) {
  const { epicReport, epicReportLoading, requestEpicReport, showToast } = useHespa();

  useEffect(() => {
    if (open) requestEpicReport(board);
  }, [open, board, requestEpicReport]);

  const report = epicReport && (epicReport.board ?? null) === board ? epicReport : null;
  const html = useMemo(() => (report ? renderMarkdown(report.markdown) : ""), [report]);

  const copy = async () => {
    if (!report) return;
    try {
      await navigator.clipboard.writeText(report.markdown);
      showToast("Report copied", true);
    } catch {
      showToast("Copy failed — select the text manually.", false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle>Epic Report</DialogTitle>
          <DialogDescription>
            {board ? (
              <>
                Board <span className="font-mono text-foreground">{board}</span>
              </>
            ) : (
              "All boards"
            )}
            {report ? ` · generated ${formatDateTime(report.generated_at)}` : ""}
          </DialogDescription>
        </DialogHeader>
        {report ? (
          <div
            className="hespa-md hespa-md-compact max-h-[min(60dvh,520px)] overflow-y-auto rounded-lg border border-border bg-background/60 px-3.5 py-3"
            onClick={handleMarkdownCopyClick}
            dangerouslySetInnerHTML={{ __html: html }}
          />
        ) : (
          <div className="flex items-center justify-center gap-1.5 rounded-lg border border-dashed border-border px-3 py-10 text-xs text-muted-foreground">
            {epicReportLoading ? (
              <>
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                Generating report…
              </>
            ) : (
              "No report yet."
            )}
          </div>
        )}
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={epicReportLoading}
            onClick={() => requestEpicReport(board)}
          >
            {epicReportLoading ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <RefreshCw className="h-3.5 w-3.5" />
            )}
            Refresh
          </Button>
          <Button type="button" variant="default" size="sm" disabled={!report} onClick={copy}>
            <Copy className="h-3.5 w-3.5" />
            Copy
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
