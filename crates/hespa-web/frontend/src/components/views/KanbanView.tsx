import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Bot as BotIcon,
  Check,
  CheckCircle2,
  ClipboardList,
  Clock,
  FileDiff,
  GitBranch,
  GitPullRequest,
  Link2,
  ListChecks,
  Loader2,
  MessageSquare,
  PauseCircle,
  Play,
  Plus,
  RefreshCw,
  Reply,
  Send,
  Settings2,
  ShieldCheck,
  Sparkles,
  Target,
  Trash2,
  X,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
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
import { Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/ui/sheet";
import { formatDateTime, formatTime, parkStatusLine } from "@/lib/format";
import { useHespa } from "@/lib/store";
import type {
  KanbanPlan,
  KanbanShipMode,
  KanbanStatus,
  KanbanTask,
  KanbanWorkspaceMode,
  SessionPark,
} from "@/lib/types";
import { cn } from "@/lib/utils";
import { useBoardDrag } from "@/lib/boardDrag";
import {
  BoardSettingsDialog,
  EpicReportDialog,
  KanbanShipSection,
  ShipCardBadges,
  hasShipSection,
} from "./KanbanShip";

const BOARD_COLUMNS: { id: KanbanStatus; label: string; dot: string }[] = [
  { id: "planned", label: "Planned", dot: "border border-dashed border-muted-foreground/70" },
  { id: "todo", label: "Todo", dot: "bg-muted-foreground/50" },
  { id: "ready", label: "Ready", dot: "bg-foreground/60" },
  { id: "running", label: "Running", dot: "bg-signal" },
  { id: "review", label: "Review", dot: "bg-warning" },
  { id: "awaiting_ci", label: "Awaiting CI", dot: "bg-warning/50" },
  { id: "blocked", label: "Blocked", dot: "bg-destructive" },
  { id: "done", label: "Done", dot: "bg-success" },
];

export function KanbanView() {
  const {
    kanbanBoardName,
    switchKanbanBoard,
    kanbanTasks,
    kanbanContracts,
    setKanbanContract,
    selectedKanbanTask,
    setSelectedKanbanTask,
    bots,
    sessionsByBot,
    sendFrame,
    selectSession,
    openDiffReview,
    confirmAction,
    showToast,
    kanbanShipDialog,
    clearKanbanShipDialog,
    kanbanPlans,
    approveKanbanPlan,
    rejectKanbanPlan,
  } = useHespa();

  const [knownBoards, setKnownBoards] = useState<string[]>(["default"]);
  const [createOpen, setCreateOpen] = useState(false);
  const [epicOpen, setEpicOpen] = useState(false);
  const [epicArchId, setEpicArchId] = useState(bots[0]?.id || "");
  const [epicCoderId, setEpicCoderId] = useState(bots[0]?.id || "");
  const [epicReviewerId, setEpicReviewerId] = useState("");
  const [epicSpec, setEpicSpec] = useState("");
  const [epicShip, setEpicShip] = useState<"" | KanbanShipMode>("");
  const [epicAutoMerge, setEpicAutoMerge] = useState<"" | "on" | "off">("");
  const [epicAutoApprove, setEpicAutoApprove] = useState<"" | "on" | "off">("");
  const [rejectPlanBoard, setRejectPlanBoard] = useState<string | null>(null);
  const [rejectFeedback, setRejectFeedback] = useState("");
  const [reportOpen, setReportOpen] = useState(false);
  const [reportBoard, setReportBoard] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsBoard, setSettingsBoard] = useState("default");

  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [assigneeId, setAssigneeId] = useState("");
  const [reviewerId, setReviewerId] = useState("");
  const [wsKind, setWsKind] = useState<"bot_cwd" | "worktree" | "dir">("worktree");
  const [wsDir, setWsDir] = useState("");
  const [goalMode, setGoalMode] = useState(true);
  const [gateCmd, setGateCmd] = useState("");
  const [parentIds, setParentIds] = useState<string[]>([]);
  const [commentDraft, setCommentDraft] = useState("");
  const [replyDraft, setReplyDraft] = useState("");
  const [contractDraft, setContractDraft] = useState("");
  const [focusReplyNonce, setFocusReplyNonce] = useState(0);
  const focusReplyPendingRef = useRef(false);
  const replyTextareaRef = useRef<HTMLTextAreaElement | null>(null);

  // Autopilot: tasks whose session sits out an engine rate limit.
  const parkedBySession = useMemo(() => {
    const out: Record<string, SessionPark> = {};
    for (const list of Object.values(sessionsByBot)) {
      for (const s of list) if (s.parked) out[s.id] = s.parked;
    }
    return out;
  }, [sessionsByBot]);
  const parkOf = (task: KanbanTask): SessionPark | null =>
    task.session_id ? parkedBySession[task.session_id] || null : null;

  const openEpicReport = () => {
    setReportBoard(kanbanBoardName || null);
    setReportOpen(true);
  };

  const openBoardSettings = () => {
    setSettingsBoard(kanbanBoardName || "default");
    setSettingsOpen(true);
  };

  // Palette / slash-command requests to open a ship dialog.
  useEffect(() => {
    if (!kanbanShipDialog) return;
    if (kanbanShipDialog.kind === "report") openEpicReport();
    else openBoardSettings();
    clearKanbanShipDialog();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kanbanShipDialog]);

  const selectedTaskId = selectedKanbanTask?.task.id || null;
  const selectedTaskContract = selectedTaskId ? kanbanContracts[selectedTaskId] || "" : "";

  useEffect(() => {
    setContractDraft(selectedTaskContract);
  }, [selectedTaskId, selectedTaskContract]);

  useEffect(() => {
    setReplyDraft("");
    setCommentDraft("");
  }, [selectedTaskId]);

  useEffect(() => {
    if (!focusReplyPendingRef.current || !selectedTaskId) return;
    const raf = window.requestAnimationFrame(() => {
      if (replyTextareaRef.current) {
        focusReplyPendingRef.current = false;
        replyTextareaRef.current.focus();
        replyTextareaRef.current.scrollIntoView({ behavior: "smooth", block: "center" });
      }
    });
    return () => window.cancelAnimationFrame(raf);
  }, [focusReplyNonce, selectedTaskId]);

  useEffect(() => {
    setKnownBoards((prev) => {
      const next = new Set(prev);
      next.add("default");
      if (kanbanBoardName) next.add(kanbanBoardName);
      for (const t of kanbanTasks) {
        const b = t.board?.trim();
        if (b) next.add(b);
      }
      if (next.size === prev.length && prev.every((b) => next.has(b))) {
        return prev;
      }
      const others = Array.from(next)
        .filter((b) => b !== "default")
        .sort((a, b) => a.localeCompare(b));
      return ["default", ...others];
    });
  }, [kanbanTasks, kanbanBoardName]);

  // A card dropped on another column shows there right away; the override lapses once the
  // daemon reports any status for it (or after a few seconds without an answer).
  const [dropped, setDropped] = useState<Record<string, { from: KanbanStatus; to: KanbanStatus }>>({});
  const visibleTasks = useMemo(() => {
    const base = kanbanBoardName ? kanbanTasks.filter((t) => t.board === kanbanBoardName) : kanbanTasks;
    if (Object.keys(dropped).length === 0) return base;
    return base.map((t) => {
      const d = dropped[t.id];
      return d && t.status === d.from ? { ...t, status: d.to } : t;
    });
  }, [kanbanTasks, kanbanBoardName, dropped]);
  const boardRef = useRef<HTMLDivElement | null>(null);
  const drag = useBoardDrag(boardRef, (id, column) => {
    const task = kanbanTasks.find((t) => t.id === id);
    if (!task) return;
    const to = column as KanbanStatus;
    setDropped((d) => ({ ...d, [id]: { from: task.status, to } }));
    sendFrame({ type: "update_kanban_task", task_id: id, status: to });
    window.setTimeout(() => {
      setDropped((d) => {
        if (!(id in d)) return d;
        const next = { ...d };
        delete next[id];
        return next;
      });
    }, 4000);
  });
  const { settle } = drag;
  useLayoutEffect(() => {
    settle();
  }, [dropped, settle]);

  const taskMap = useMemo(() => {
    const m = new Map<string, KanbanTask>();
    for (const t of kanbanTasks) m.set(t.id, t);
    return m;
  }, [kanbanTasks]);

  const targetBoard = kanbanBoardName || "default";

  // Open (drafting / pending) epic plans of the selected board, or of every board.
  const openPlans = useMemo(
    () =>
      Object.values(kanbanPlans)
        .filter((p) => p.status === "drafting" || p.status === "pending")
        .filter((p) => !kanbanBoardName || p.board === kanbanBoardName)
        .sort((a, b) => a.board.localeCompare(b.board)),
    [kanbanPlans, kanbanBoardName]
  );

  // The Planned column only shows while it has cards or a plan is open.
  const columns = useMemo(
    () =>
      BOARD_COLUMNS.filter(
        (c) =>
          c.id !== "planned" ||
          openPlans.length > 0 ||
          visibleTasks.some((t) => t.status === "planned")
      ),
    [openPlans, visibleTasks]
  );

  const openPlanSession = (plan: KanbanPlan) => {
    const sid = plan.session_id;
    if (!sid) return;
    for (const [bid, list] of Object.entries(sessionsByBot)) {
      if (list.some((x) => x.id === sid)) {
        selectSession(bid, sid);
        return;
      }
    }
    showToast("The architect's thread is not loaded on this device", false);
  };

  const handleApprovePlan = (plan: KanbanPlan) => {
    if (approveKanbanPlan(plan.board)) {
      showToast(`Plan approved — tasks on "${plan.board}" start as dependencies finish`, true);
    }
  };

  const openRejectPlan = (plan: KanbanPlan) => {
    setRejectFeedback("");
    setRejectPlanBoard(plan.board);
  };

  const submitRejectPlan = (withFeedback: boolean) => {
    if (!rejectPlanBoard) return;
    const feedback = withFeedback ? rejectFeedback.trim() : "";
    if (withFeedback && !feedback) return;
    if (rejectKanbanPlan(rejectPlanBoard, feedback || null)) {
      const replans = Boolean(feedback && kanbanPlans[rejectPlanBoard]?.session_id);
      showToast(
        replans
          ? "Feedback sent — the architect re-plans"
          : feedback
            ? "Plan rejected — feedback saved (no architect thread to re-plan)"
            : "Plan discarded — planned tasks removed",
        true
      );
      setRejectPlanBoard(null);
      setRejectFeedback("");
    }
  };

  const botName = (id: string | null) =>
    id ? bots.find((b) => b.id === id)?.name || "bot" : "unassigned";

  const handleCreate = (e: React.FormEvent) => {
    e.preventDefault();
    if (!title.trim()) return;
    const workspace_mode: KanbanWorkspaceMode =
      wsKind === "worktree"
        ? { kind: "worktree" }
        : wsKind === "dir" && wsDir.trim()
          ? { kind: "dir", path: wsDir.trim() }
          : { kind: "bot_cwd" };

    sendFrame({
      type: "create_kanban_task",
      board: targetBoard,
      title: title.trim(),
      body: body.trim(),
      assignee_bot_id: assigneeId || null,
      reviewer_bot_id: reviewerId || null,
      workspace_mode,
      parent_ids: parentIds,
      goal_mode: goalMode,
      quality_gate_cmd: gateCmd.trim() || null,
    });
    setTitle("");
    setBody("");
    setGateCmd("");
    setParentIds([]);
    setCreateOpen(false);
    showToast("Task created", true);
  };

  const handlePlanEpic = (e: React.FormEvent) => {
    e.preventDefault();
    const arch = epicArchId || bots[0]?.id;
    if (!arch || !epicSpec.trim()) return;
    sendFrame({
      type: "plan_epic",
      bot_id: arch,
      coder_bot_id: epicCoderId || arch,
      reviewer_bot_id: epicReviewerId || null,
      board: targetBoard,
      spec: epicSpec.trim(),
      ship: epicShip || null,
      auto_merge: epicAutoMerge === "" ? null : epicAutoMerge === "on",
      auto_approve: epicAutoApprove === "" ? null : epicAutoApprove === "on",
    });
    setEpicSpec("");
    setEpicOpen(false);
  };

  const openTaskDetail = (task: KanbanTask, opts?: { focusReply?: boolean }) => {
    if (opts?.focusReply) {
      focusReplyPendingRef.current = true;
      setFocusReplyNonce((n) => n + 1);
    } else {
      focusReplyPendingRef.current = false;
    }
    setSelectedKanbanTask({ task, comments: [] });
    sendFrame({ type: "get_kanban_task", task_id: task.id });
  };

  const moveTask = (taskId: string, status: KanbanStatus) => {
    sendFrame({ type: "update_kanban_task", task_id: taskId, status });
  };

  const submitDecisionReply = (rawMessage: string) => {
    if (!selectedKanbanTask) return;
    const message = rawMessage.trim();
    if (!message) return;
    const taskId = selectedKanbanTask.task.id;
    const sent = sendFrame({
      type: "reply_kanban_task",
      task_id: taskId,
      message,
      resume: true,
    });
    if (!sent) return;
    setReplyDraft("");
    showToast("Decision sent — resuming task", true);
    window.setTimeout(() => {
      sendFrame({ type: "get_kanban_task", task_id: taskId }, { silent: true });
    }, 250);
  };

  const handleDecisionReplySubmit = (e: React.FormEvent) => {
    e.preventDefault();
    submitDecisionReply(replyDraft);
  };

  const prefillDecisionReply = (text: string) => {
    setReplyDraft(text);
    window.requestAnimationFrame(() => {
      const el = replyTextareaRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(text.length, text.length);
      }
    });
  };

  const handleAddComment = (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedKanbanTask || !commentDraft.trim()) return;
    sendFrame({
      type: "add_kanban_comment",
      task_id: selectedKanbanTask.task.id,
      author: "operator",
      body: commentDraft.trim(),
    });
    setCommentDraft("");
    window.setTimeout(() => {
      sendFrame({ type: "get_kanban_task", task_id: selectedKanbanTask.task.id });
    }, 200);
  };

  const handleSaveContract = (e: React.FormEvent) => {
    e.preventDefault();
    if (!selectedKanbanTask) return;
    setKanbanContract(selectedKanbanTask.task.id, contractDraft.trim() || null);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 min-h-12 border-b border-border px-4 py-2 sm:px-6">
        <div className="flex flex-wrap items-center gap-2">
          <NativeSelect
            aria-label="Kanban board"
            value={kanbanBoardName}
            onChange={(e) => switchKanbanBoard(e.target.value)}
            className="h-9 w-40 sm:h-7 sm:text-xs"
          >
            <option value="">All boards</option>
            {knownBoards.map((b) => (
              <option key={b} value={b}>
                {b}
              </option>
            ))}
          </NativeSelect>
          <span className="text-xs text-muted-foreground tabular-nums">
            {visibleTasks.filter((t) => t.status !== "archived").length} tasks
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              sendFrame({ type: "list_kanban", board: null });
              sendFrame({ type: "list_kanban_contracts" }, { silent: true });
              sendFrame({ type: "list_kanban_plans" }, { silent: true });
            }}
          >
            <RefreshCw className="h-3.5 w-3.5" />
            Refresh
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              sendFrame({ type: "dispatch_kanban", board: kanbanBoardName || null });
              showToast("Dispatched ready Kanban tasks", true);
            }}
          >
            <Play className="h-3.5 w-3.5" />
            Dispatch Ready
          </Button>
          <Button
            variant="outline"
            size="sm"
            title={`Epic report for ${kanbanBoardName ? `board "${kanbanBoardName}"` : "all boards"}`}
            onClick={openEpicReport}
          >
            <ClipboardList className="h-3.5 w-3.5" />
            Report
          </Button>
          <Button
            variant="outline"
            size="sm"
            title={`Ship settings for board "${kanbanBoardName || "default"}"`}
            onClick={openBoardSettings}
          >
            <Settings2 className="h-3.5 w-3.5" />
            Ship Settings
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              setEpicArchId(bots[0]?.id || "");
              setEpicCoderId(bots[0]?.id || "");
              setEpicShip("");
              setEpicAutoMerge("");
              setEpicAutoApprove("");
              setEpicOpen(true);
            }}
          >
            <Sparkles className="h-3.5 w-3.5" />
            Plan Epic
          </Button>
          <Button variant="default" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="h-3.5 w-3.5" />
            New Task
          </Button>
        </div>
      </div>

      {/* Epic plans waiting for approval */}
      {openPlans.length > 0 && (
        <div className="space-y-2 border-b border-border px-4 py-2.5 sm:px-6">
          {openPlans.map((plan) => (
            <EpicPlanBanner
              key={plan.board}
              plan={plan}
              showBoard={!kanbanBoardName}
              onApprove={() => handleApprovePlan(plan)}
              onReject={() => openRejectPlan(plan)}
              onOpenThread={plan.session_id ? () => openPlanSession(plan) : undefined}
            />
          ))}
        </div>
      )}

      {/* Multi-Column Board */}
      <div className="min-h-0 flex-1 overflow-x-auto overflow-y-hidden p-4 sm:p-5">
        <div ref={boardRef} className="flex h-full min-w-max gap-3.5">
          {columns.map((col) => {
            const colTasks = visibleTasks.filter((t) => t.status === col.id);
            const planned = col.id === "planned";
            return (
              <div
                key={col.id}
                data-testid={`kanban-column-${col.id}`}
                data-board-drop={col.id}
                className={cn(
                  "flex h-full w-[288px] shrink-0 flex-col rounded-xl bg-muted/50 ring-0 ring-signal/40 transition-[box-shadow,background-color] duration-150 dark:bg-muted/40",
                  drag.dropTarget === col.id && drag.draggingId && "bg-signal/5 ring-2",
                  planned && "border border-dashed border-border bg-transparent dark:bg-transparent"
                )}
              >
                <div className="flex items-center justify-between px-3 pb-1 pt-2.5">
                  <div className="flex items-center gap-2">
                    <span className={cn("h-2 w-2 rounded-full", col.dot)} />
                    <span className="text-sm font-medium text-foreground">{col.label}</span>
                  </div>
                  <span className="px-1 text-xs text-subtle-foreground tabular-nums">
                    {colTasks.length}
                  </span>
                </div>

                <div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-2">
                  {colTasks.length === 0 ? (
                    <div className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-xs text-subtle-foreground">
                      {planned ? "No planned tasks yet" : "Empty"}
                    </div>
                  ) : (
                    colTasks.map((task) => (
                      <div
                        key={task.id}
                        data-flip-key={task.id}
                        onPointerDown={(e) => drag.onCardPointerDown(e, task.id, task.status)}
                        onClick={() => {
                          if (!drag.consumeClick()) openTaskDetail(task);
                        }}
                        className={cn(
                          "group cursor-pointer space-y-2 rounded-lg border border-border bg-card p-3 shadow-xs transition-[border-color,box-shadow,opacity] duration-150 hover:border-border-strong hover:shadow-sm",
                          drag.draggingId === task.id && "opacity-35",
                          planned && "border-dashed bg-card/60 shadow-none"
                        )}
                      >
                        <div className="text-sm font-medium leading-snug text-foreground">
                          {task.title}
                        </div>
                        {task.body && (
                          <p className="line-clamp-2 text-xs text-muted-foreground">{task.body}</p>
                        )}
                        <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                          {!kanbanBoardName && task.board && task.board !== "default" && (
                            <Badge variant="secondary" title={`Board: ${task.board}`}>
                              {task.board}
                            </Badge>
                          )}
                          <Badge variant="outline">
                            <BotIcon className="h-3 w-3" />
                            {botName(task.assignee_bot_id)}
                          </Badge>
                          {task.reviewer_bot_id && (
                            <Badge variant="warning">
                              review: {botName(task.reviewer_bot_id)}
                            </Badge>
                          )}
                          {task.workspace_mode.kind === "worktree" && (
                            <Badge variant="info">
                              <GitBranch className="h-3 w-3" />
                              WT
                            </Badge>
                          )}
                          {task.goal_mode && (
                            <Badge variant="secondary">
                              <Target className="h-3 w-3" />
                              goal
                            </Badge>
                          )}
                          {task.quality_gate_cmd && (
                            <Badge variant="success">
                              <ShieldCheck className="h-3 w-3" />
                              gate
                            </Badge>
                          )}
                          {parkOf(task) && (
                            <Badge variant="warning" title={parkStatusLine(parkOf(task)!)}>
                              <PauseCircle className="h-3 w-3" />
                              {formatTime(parkOf(task)!.until)}
                            </Badge>
                          )}
                          {kanbanContracts[task.id] && (
                            <Badge
                              variant="secondary"
                              className="border-border bg-secondary text-foreground"
                              title={`GitHub CI completion contract: ${kanbanContracts[task.id]}`}
                            >
                              <GitPullRequest className="h-3 w-3 text-muted-foreground" />
                              CI: {kanbanContracts[task.id]}
                            </Badge>
                          )}
                          {task.parent_ids.length > 0 &&
                            task.parent_ids.map((pid) => {
                              const parent = taskMap.get(pid);
                              const satisfied = parent?.status === "done";
                              return (
                                <Badge
                                  key={pid}
                                  variant={satisfied ? "success" : "warning"}
                                  title={parent ? `Depends on: ${parent.title} (${parent.status})` : `Depends on ${pid}`}
                                >
                                  {satisfied ? (
                                    <CheckCircle2 className="h-3 w-3" />
                                  ) : (
                                    <Link2 className="h-3 w-3" />
                                  )}
                                  <span className="max-w-[110px] truncate">
                                    {parent ? parent.title : pid.slice(0, 6)}
                                  </span>
                                </Badge>
                              );
                            })}
                        </div>
                        <ShipCardBadges task={task} />
                        {(task.status === "blocked" || (task.session_id && task.assignee_bot_id)) && (
                          <div className="flex flex-wrap items-center gap-1.5 pt-1">
                            {task.session_id && task.assignee_bot_id && (
                              <>
                                <Button
                                  variant="outline"
                                  size="xs"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    selectSession(task.assignee_bot_id!, task.session_id!);
                                  }}
                                >
                                  <MessageSquare className="h-3 w-3" />
                                  Live Session
                                </Button>
                                <Button
                                  variant="ghost"
                                  size="xs"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    openDiffReview(task.session_id!, task.id);
                                  }}
                                >
                                  <FileDiff className="h-3 w-3" />
                                  Review Diff
                                </Button>
                              </>
                            )}
                            {task.status === "blocked" && (
                              <Button
                                variant="outline"
                                size="xs"
                                className="border-warning/30 bg-warning-soft text-warning hover:bg-warning-soft hover:text-warning"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  openTaskDetail(task, { focusReply: true });
                                }}
                              >
                                <Reply className="h-3 w-3" />
                                Reply
                              </Button>
                            )}
                          </div>
                        )}
                        {task.last_error && (
                          <div
                            className={cn(
                              "rounded border px-2 py-1.5 text-2xs leading-snug line-clamp-2 whitespace-pre-wrap break-words",
                              task.status === "blocked"
                                ? "border-warning/30 bg-warning-soft text-warning "
                                : "border-destructive/30 bg-destructive/10 font-mono text-destructive"
                            )}
                          >
                            {task.last_error}
                          </div>
                        )}
                      </div>
                    ))
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {/* Create Task Dialog */}
      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New Kanban Task</DialogTitle>
            <DialogDescription>
              Assign a bot, workspace strategy, and optional shell quality gate.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleCreate} className="space-y-3.5">
            <div className="space-y-1.5">
              <label htmlFor="kanban-task-title" className="text-xs font-medium text-foreground">
                Title
              </label>
              <Input
                id="kanban-task-title"
                required
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder="Implement cache layer with tests"
              />
            </div>
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-foreground">Description</label>
              <Textarea
                rows={3}
                value={body}
                onChange={(e) => setBody(e.target.value)}
                placeholder="Acceptance criteria, edge cases, or references…"
              />
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-foreground">Assignee Bot (Coder)</label>
                <NativeSelect value={assigneeId} onChange={(e) => setAssigneeId(e.target.value)}>
                  <option value="">Unassigned</option>
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-foreground">
                  Cross-Engine Reviewer (optional)
                </label>
                <NativeSelect value={reviewerId} onChange={(e) => setReviewerId(e.target.value)}>
                  <option value="">None (direct to Done)</option>
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
            </div>
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-foreground">Workspace</label>
              <NativeSelect
                value={wsKind}
                onChange={(e) => setWsKind(e.target.value as "bot_cwd" | "worktree" | "dir")}
              >
                <option value="worktree">Isolated Git Worktree</option>
                <option value="bot_cwd">Bot Workspace Directory</option>
                <option value="dir">Custom Directory</option>
              </NativeSelect>
            </div>
            {wsKind === "dir" && (
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-foreground">Directory Path</label>
                <Input
                  value={wsDir}
                  onChange={(e) => setWsDir(e.target.value)}
                  className="font-mono"
                  placeholder="/path/to/repo"
                />
              </div>
            )}
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-foreground">
                Shell Quality Gate (optional)
              </label>
              <Input
                value={gateCmd}
                onChange={(e) => setGateCmd(e.target.value)}
                className="font-mono"
                placeholder="cargo test --workspace"
              />
            </div>
            {visibleTasks.length > 0 && (
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-foreground">
                  Parent Dependencies (optional)
                </label>
                <div className="flex max-h-28 flex-wrap gap-1.5 overflow-y-auto rounded-md border border-border bg-muted/20 p-2">
                  {visibleTasks
                    .filter((t) => t.status !== "archived")
                    .map((t) => {
                      const active = parentIds.includes(t.id);
                      return (
                        <button
                          key={t.id}
                          type="button"
                          onClick={() =>
                            setParentIds((prev) =>
                              prev.includes(t.id)
                                ? prev.filter((x) => x !== t.id)
                                : [...prev, t.id]
                            )
                          }
                          className={cn(
                            "rounded border px-2 py-0.5 text-2xs cursor-pointer transition-colors",
                            active
                              ? "border-primary bg-primary text-primary-foreground"
                              : "border-border bg-background text-muted-foreground hover:text-foreground"
                          )}
                        >
                          {t.title}
                        </button>
                      );
                    })}
                </div>
              </div>
            )}
            <label className="flex items-center gap-2 text-xs text-foreground cursor-pointer">
              <input
                type="checkbox"
                checked={goalMode}
                onChange={(e) => setGoalMode(e.target.checked)}
                className="rounded border-input"
              />
              <span>Run in autonomous Goal Mode (Ralph-loop until gate passes)</span>
            </label>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                Create Task
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Plan Epic -> Kanban DAG Dialog */}
      <Dialog open={epicOpen} onOpenChange={setEpicOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Plan Epic → Kanban DAG</DialogTitle>
            <DialogDescription>
              Decompose a feature or spec into parallel worktree tasks with dependencies and shell quality gates.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handlePlanEpic} className="space-y-3.5">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="space-y-1">
                <label className="text-xs font-medium">Architect Bot</label>
                <NativeSelect value={epicArchId} onChange={(e) => setEpicArchId(e.target.value)}>
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Coder Bot</label>
                <NativeSelect value={epicCoderId} onChange={(e) => setEpicCoderId(e.target.value)}>
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Reviewer Bot</label>
                <NativeSelect
                  value={epicReviewerId}
                  onChange={(e) => setEpicReviewerId(e.target.value)}
                >
                  <option value="">None</option>
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="space-y-1">
                <label className="text-xs font-medium" htmlFor="epic-ship">
                  Ship
                </label>
                <NativeSelect
                  id="epic-ship"
                  value={epicShip}
                  onChange={(e) => setEpicShip(e.target.value as "" | KanbanShipMode)}
                >
                  <option value="">Inherit</option>
                  <option value="pr">Pull request</option>
                  <option value="none">None</option>
                </NativeSelect>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium" htmlFor="epic-auto-merge">
                  Auto-merge
                </label>
                <NativeSelect
                  id="epic-auto-merge"
                  value={epicAutoMerge}
                  onChange={(e) => setEpicAutoMerge(e.target.value as "" | "on" | "off")}
                >
                  <option value="">Inherit</option>
                  <option value="on">On</option>
                  <option value="off">Off</option>
                </NativeSelect>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium" htmlFor="epic-auto-approve">
                  Auto-approve plan
                </label>
                <NativeSelect
                  id="epic-auto-approve"
                  value={epicAutoApprove}
                  onChange={(e) => setEpicAutoApprove(e.target.value as "" | "on" | "off")}
                >
                  <option value="">Inherit</option>
                  <option value="on">On</option>
                  <option value="off">Off</option>
                </NativeSelect>
              </div>
            </div>
            <p className="text-2xs text-muted-foreground">
              Without auto-approve, the planned tasks wait in Planned until you approve the plan.
            </p>
            <div className="space-y-1">
              <label className="text-xs font-medium">Epic Specification</label>
              <Textarea
                required
                rows={5}
                value={epicSpec}
                onChange={(e) => setEpicSpec(e.target.value)}
                placeholder="Describe the feature, architecture constraints, and test expectations…"
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setEpicOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                <Sparkles className="h-3.5 w-3.5" />
                Plan DAG
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Reject Epic Plan Dialog */}
      <Dialog
        open={rejectPlanBoard !== null}
        onOpenChange={(o) => {
          if (!o) setRejectPlanBoard(null);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Reject Epic Plan</DialogTitle>
            <DialogDescription>
              Board <span className="font-mono text-foreground">{rejectPlanBoard}</span>. With
              feedback the architect re-plans; without it the planned tasks are deleted.
            </DialogDescription>
          </DialogHeader>
          <form
            className="space-y-3.5"
            onSubmit={(e) => {
              e.preventDefault();
              submitRejectPlan(true);
            }}
          >
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-foreground" htmlFor="plan-feedback">
                Feedback (optional)
              </label>
              <Textarea
                id="plan-feedback"
                rows={4}
                value={rejectFeedback}
                onChange={(e) => setRejectFeedback(e.target.value)}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && rejectFeedback.trim()) {
                    e.preventDefault();
                    submitRejectPlan(true);
                  }
                }}
                placeholder="What should change? e.g. split the API task, drop the migration…"
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setRejectPlanBoard(null)}>
                Cancel
              </Button>
              <Button type="button" variant="destructive" onClick={() => submitRejectPlan(false)}>
                <Trash2 className="h-3.5 w-3.5" />
                Discard plan
              </Button>
              <Button type="submit" variant="default" disabled={!rejectFeedback.trim()}>
                <Send className="h-3.5 w-3.5" />
                Send feedback &amp; re-plan
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <EpicReportDialog open={reportOpen} onOpenChange={setReportOpen} board={reportBoard} />
      <BoardSettingsDialog
        open={settingsOpen}
        onOpenChange={setSettingsOpen}
        board={settingsBoard}
      />

      {/* Task Detail Inspector Sheet */}
      <Sheet
        open={Boolean(selectedKanbanTask)}
        onOpenChange={(o) => {
          if (!o) {
            focusReplyPendingRef.current = false;
            setSelectedKanbanTask(null);
          }
        }}
      >
        <SheetContent
          side="right"
          onOpenAutoFocus={(e) => {
            if (focusReplyPendingRef.current && replyTextareaRef.current) {
              e.preventDefault();
              focusReplyPendingRef.current = false;
              replyTextareaRef.current.focus();
              replyTextareaRef.current.scrollIntoView({ behavior: "smooth", block: "center" });
            }
          }}
        >
          {selectedKanbanTask && (
            <div className="flex h-full flex-col">
              <div className="border-b border-border px-5 py-4 pr-10 space-y-1">
                <SheetTitle className="text-sm font-semibold text-foreground">
                  {selectedKanbanTask.task.title}
                </SheetTitle>
                <SheetDescription className="font-mono text-2xs text-muted-foreground">
                  {selectedKanbanTask.task.board && selectedKanbanTask.task.board !== "default"
                    ? `${selectedKanbanTask.task.board} · `
                    : ""}
                  Updated {formatDateTime(selectedKanbanTask.task.updated_at)}
                </SheetDescription>
              </div>

              <div className="min-h-0 flex-1 space-y-5 overflow-y-auto p-5">
                {(selectedKanbanTask.task.status === "blocked" ||
                  selectedKanbanTask.task.status === "review" ||
                  Boolean(selectedKanbanTask.task.last_error)) && (
                  <div className="rounded-xl border border-warning/30 bg-warning/[0.08] p-3.5 space-y-3">
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-1.5 text-xs font-semibold text-warning">
                        <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-warning" />
                        <span>
                          {selectedKanbanTask.task.status === "blocked"
                            ? "Needs Decision · Blocked"
                            : selectedKanbanTask.task.status === "review"
                              ? "Needs Decision · Review"
                              : "Task Blocker"}
                        </span>
                      </div>
                      <Badge variant="warning">{selectedKanbanTask.task.status}</Badge>
                    </div>

                    {selectedKanbanTask.task.last_error ? (
                      <div className="rounded-lg border border-warning/30 bg-background/85 px-3 py-2.5 text-xs leading-relaxed text-foreground whitespace-pre-wrap break-words select-text">
                        {selectedKanbanTask.task.last_error}
                      </div>
                    ) : (
                      <p className="text-xs leading-relaxed text-muted-foreground">
                        This task is waiting on your decision or review feedback. Send instructions
                        below to unblock and resume the bot.
                      </p>
                    )}

                    <form onSubmit={handleDecisionReplySubmit} className="space-y-2.5 pt-0.5">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <label
                          htmlFor="kanban-answer-resume"
                          className="text-xs font-medium text-warning"
                        >
                          Answer &amp; Resume
                        </label>
                        <div className="flex flex-wrap items-center gap-1.5">
                          <Button
                            type="button"
                            variant="success"
                            size="xs"
                            title="Send approval immediately and resume bot"
                            onClick={() =>
                              submitDecisionReply("Approved — please proceed as proposed.")
                            }
                          >
                            <Check className="h-3 w-3" />
                            Go / Approve
                          </Button>
                          <Button
                            type="button"
                            variant="outline"
                            size="xs"
                            title="Prefill defer note in composer"
                            onClick={() =>
                              prefillDecisionReply("Defer for now — revisit later.")
                            }
                          >
                            <Clock className="h-3 w-3" />
                            Later / Defer
                          </Button>
                        </div>
                      </div>

                      <Textarea
                        id="kanban-answer-resume"
                        ref={replyTextareaRef}
                        rows={3}
                        value={replyDraft}
                        onChange={(e) => setReplyDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && replyDraft.trim()) {
                            e.preventDefault();
                            submitDecisionReply(replyDraft);
                          }
                        }}
                        placeholder='Type your decision or instructions (e.g. "Approve (1), defer (2)")…'
                        className="bg-background text-xs leading-relaxed"
                      />

                      <div className="flex items-center justify-between gap-2">
                        <span className="font-mono text-2xs text-muted-foreground">
                          ⌘↵ to send &amp; resume
                        </span>
                        <Button
                          type="submit"
                          variant="default"
                          size="sm"
                          disabled={!replyDraft.trim()}
                        >
                          <Send className="h-3.5 w-3.5" />
                          Send &amp; Resume Bot
                        </Button>
                      </div>
                    </form>
                  </div>
                )}
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <label className="text-xs font-medium text-muted-foreground">
                      Status
                    </label>
                    <NativeSelect
                      value={selectedKanbanTask.task.status}
                      onChange={(e) =>
                        moveTask(selectedKanbanTask.task.id, e.target.value as KanbanStatus)
                      }
                    >
                      {BOARD_COLUMNS.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.label}
                        </option>
                      ))}
                      <option value="archived">Archived</option>
                    </NativeSelect>
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs font-medium text-muted-foreground">
                      Assignee
                    </label>
                    <NativeSelect
                      value={selectedKanbanTask.task.assignee_bot_id || ""}
                      onChange={(e) =>
                        sendFrame({
                          type: "update_kanban_task",
                          task_id: selectedKanbanTask.task.id,
                          assignee_bot_id: e.target.value || null,
                        })
                      }
                    >
                      <option value="">Unassigned</option>
                      {bots.map((b) => (
                        <option key={b.id} value={b.id}>
                          {b.name}
                        </option>
                      ))}
                    </NativeSelect>
                  </div>
                </div>

                <div className="space-y-1">
                  <label className="text-xs font-medium text-muted-foreground">
                    Cross-Engine Reviewer
                  </label>
                  <NativeSelect
                    value={selectedKanbanTask.task.reviewer_bot_id || ""}
                    onChange={(e) =>
                      sendFrame({
                        type: "update_kanban_task",
                        task_id: selectedKanbanTask.task.id,
                        reviewer_bot_id: e.target.value || null,
                      })
                    }
                  >
                    <option value="">None</option>
                    {bots.map((b) => (
                      <option key={b.id} value={b.id}>
                        {b.name}
                      </option>
                    ))}
                  </NativeSelect>
                </div>

                {selectedKanbanTask.task.status === "planned" && (
                  <div className="flex items-start gap-2 rounded-lg border border-dashed border-border bg-muted/20 p-2.5 text-xs">
                    <ListChecks className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                    <div className="min-w-0 text-muted-foreground">
                      Part of the epic plan for board{" "}
                      <span className="font-mono text-foreground">
                        {selectedKanbanTask.task.board || "default"}
                      </span>
                      . It starts once the plan is approved; edit or delete it until then.
                    </div>
                  </div>
                )}

                {hasShipSection(selectedKanbanTask.task) && (
                  <KanbanShipSection
                    key={selectedKanbanTask.task.id}
                    task={selectedKanbanTask.task}
                    onOpenTask={openTaskDetail}
                  />
                )}

                {selectedKanbanTask.task.session_id && (
                  <div className="flex flex-wrap items-center gap-2">
                    {selectedKanbanTask.task.assignee_bot_id && (
                      <Button
                        variant="default"
                        size="sm"
                        onClick={() => {
                          selectSession(
                            selectedKanbanTask.task.assignee_bot_id!,
                            selectedKanbanTask.task.session_id!
                          );
                          setSelectedKanbanTask(null);
                        }}
                      >
                        <MessageSquare className="h-3.5 w-3.5" />
                        Open Live Session
                      </Button>
                    )}
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => {
                        openDiffReview(
                          selectedKanbanTask.task.session_id!,
                          selectedKanbanTask.task.id
                        );
                      }}
                    >
                      <FileDiff className="h-3.5 w-3.5" />
                      Review Diff & PR
                    </Button>
                  </div>
                )}

                {selectedKanbanTask.task.body && (
                  <div className="space-y-1.5">
                    <div className="text-xs font-medium text-muted-foreground">
                      Description
                    </div>
                    <div className="rounded-lg border border-border bg-muted/30 p-3 text-xs whitespace-pre-wrap break-words text-foreground">
                      {selectedKanbanTask.task.body}
                    </div>
                  </div>
                )}

                {selectedKanbanTask.task.parent_ids.length > 0 && (
                  <div className="space-y-1.5">
                    <div className="text-xs font-medium text-muted-foreground">
                      Parent Dependencies ({selectedKanbanTask.task.parent_ids.length})
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {selectedKanbanTask.task.parent_ids.map((pid) => {
                        const parent = taskMap.get(pid);
                        return (
                          <button
                            key={pid}
                            type="button"
                            disabled={!parent}
                            onClick={() => parent && openTaskDetail(parent)}
                            className="inline-flex items-center gap-1.5 rounded-md border border-border bg-secondary/60 px-2 py-1 text-xs text-foreground hover:bg-accent disabled:opacity-60 cursor-pointer"
                          >
                            <Link2 className="h-3 w-3 text-muted-foreground" />
                            <span>{parent ? parent.title : pid.slice(0, 8)}</span>
                            {parent && (
                              <Badge
                                variant={parent.status === "done" ? "success" : "warning"}
                                className="px-1 py-0 text-2xs"
                              >
                                {parent.status}
                              </Badge>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {parkOf(selectedKanbanTask.task) && (
                  <div className="flex items-start gap-2 rounded-lg border border-border bg-card p-2.5 text-xs">
                    <PauseCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-warning" />
                    <div className="min-w-0">
                      <div className="font-medium text-foreground">
                        {parkStatusLine(parkOf(selectedKanbanTask.task)!)}
                      </div>
                      <div className="text-muted-foreground">
                        {parkOf(selectedKanbanTask.task)!.reason} · continues automatically
                      </div>
                    </div>
                  </div>
                )}

                {selectedKanbanTask.task.quality_gate_cmd && (
                  <div className="space-y-1.5">
                    <div className="text-xs font-medium text-muted-foreground">
                      Quality Gate
                    </div>
                    <pre className="rounded-lg border border-border bg-background p-2.5 font-mono text-xs text-foreground">
                      {selectedKanbanTask.task.quality_gate_cmd}
                    </pre>
                  </div>
                )}

                <div className="space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <div className="text-xs font-medium text-muted-foreground">
                      CI Completion Contract
                    </div>
                    {selectedTaskContract && (
                      <Badge
                        variant="secondary"
                        className="border-border bg-secondary text-foreground"
                      >
                        <GitPullRequest className="h-3 w-3 text-muted-foreground" />
                        CI: {selectedTaskContract}
                      </Badge>
                    )}
                  </div>
                  <form onSubmit={handleSaveContract} className="flex items-center gap-2">
                    <Input
                      value={contractDraft}
                      onChange={(e) => setContractDraft(e.target.value)}
                      className="font-mono text-xs"
                      placeholder="owner/repo"
                    />
                    <Button type="submit" variant="default" size="sm">
                      Save
                    </Button>
                    {selectedTaskContract && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => {
                          setContractDraft("");
                          setKanbanContract(selectedKanbanTask.task.id, null);
                        }}
                      >
                        Clear
                      </Button>
                    )}
                  </form>
                  <p className="text-2xs text-muted-foreground">
                    Require passing GitHub branch-protection CI checks on{" "}
                    <code className="font-mono">owner/repo</code> before transitioning to Done.
                  </p>
                </div>

                <div className="space-y-2.5">
                  <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                    <MessageSquare className="h-3.5 w-3.5" />
                    Comments ({selectedKanbanTask.comments.length})
                  </div>
                  <div className="space-y-2">
                    {selectedKanbanTask.comments.map((c) => (
                      <div
                        key={c.id}
                        className="rounded-lg border border-border bg-muted/30 p-2.5 space-y-1"
                      >
                        <div className="flex items-center justify-between font-mono text-2xs text-muted-foreground">
                          <span className="font-semibold text-foreground">{c.author}</span>
                          <span>{formatDateTime(c.created_at)}</span>
                        </div>
                        <div className="text-xs leading-relaxed whitespace-pre-wrap break-words text-foreground">
                          {c.body}
                        </div>
                      </div>
                    ))}
                  </div>
                  <form onSubmit={handleAddComment} className="flex gap-2">
                    <Input
                      value={commentDraft}
                      onChange={(e) => setCommentDraft(e.target.value)}
                      placeholder="Add progress note…"
                    />
                    <Button type="submit" size="sm">
                      Post
                    </Button>
                  </form>
                </div>
              </div>

              <div className="flex items-center justify-between border-t border-border px-5 py-3">
                <Button
                  variant="destructive"
                  size="sm"
                  onClick={() => {
                    const target = selectedKanbanTask.task;
                    confirmAction({
                      title: "Delete Kanban Task",
                      description: `Permanently delete task "${target.title}" from board "${target.board || "default"}"?`,
                      confirmLabel: "Delete Task",
                      destructive: true,
                      onConfirm: () => {
                        sendFrame({
                          type: "delete_kanban_task",
                          task_id: target.id,
                        });
                        setSelectedKanbanTask(null);
                      },
                    });
                  }}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  Delete
                </Button>
                <Button variant="outline" size="sm" onClick={() => setSelectedKanbanTask(null)}>
                  Close
                </Button>
              </div>
            </div>
          )}
        </SheetContent>
      </Sheet>
    </div>
  );
}

/** One open epic plan: drafting (Cancel) or pending approval (Approve / Reject). */
function EpicPlanBanner({
  plan,
  showBoard,
  onApprove,
  onReject,
  onOpenThread,
}: {
  plan: KanbanPlan;
  showBoard: boolean;
  onApprove: () => void;
  onReject: () => void;
  onOpenThread?: () => void;
}) {
  const pending = plan.status === "pending";
  const count = plan.task_count;
  return (
    <div
      className={cn(
        "flex flex-col gap-2 rounded-lg border px-3 py-2 sm:flex-row sm:items-center sm:gap-3",
        pending ? "border-border bg-card" : "border-dashed border-border bg-muted/20"
      )}
    >
      <div className="flex min-w-0 flex-1 items-center gap-2 text-xs">
        {pending ? (
          <ListChecks className="h-3.5 w-3.5 shrink-0 text-foreground" />
        ) : (
          <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-muted-foreground" />
        )}
        <div className="min-w-0">
          <div className="truncate">
            {pending ? (
              <span className="font-medium text-foreground">
                Plan pending approval ·{" "}
                <span className="tabular-nums">
                  {count} {count === 1 ? "task" : "tasks"}
                </span>
              </span>
            ) : (
              <span className="text-muted-foreground">Architect is drafting the plan…</span>
            )}
            {showBoard && (
              <span className="text-muted-foreground">
                {" "}
                · <span className="font-mono">{plan.board}</span>
              </span>
            )}
          </div>
          {plan.feedback && (
            <div
              className="truncate text-2xs text-muted-foreground"
              title={plan.feedback}
            >
              Last feedback: {plan.feedback}
            </div>
          )}
        </div>
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-1.5">
        {onOpenThread && (
          <Button variant="ghost" size="xs" onClick={onOpenThread}>
            <MessageSquare className="h-3 w-3" />
            Architect thread
          </Button>
        )}
        {!pending && (
          <Button
            variant="ghost"
            size="xs"
            onClick={onReject}
            title="Stop waiting for this plan (discard it or send feedback)"
          >
            <X className="h-3 w-3" />
            Cancel
          </Button>
        )}
        {pending && (
          <>
            <Button variant="outline" size="xs" onClick={onReject}>
              <X className="h-3 w-3" />
              Reject
            </Button>
            <Button variant="success" size="xs" onClick={onApprove}>
              <Check className="h-3 w-3" />
              Approve
            </Button>
          </>
        )}
      </div>
    </div>
  );
}
