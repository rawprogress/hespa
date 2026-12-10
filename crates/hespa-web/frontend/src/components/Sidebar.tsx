import { useRef, useState } from "react";
import * as DropdownMenu from "@radix-ui/react-dropdown-menu";
import { HespaMark } from "@/components/HespaMark";
import {
  Activity,
  Archive,
  ArchiveRestore,
  BarChart3,
  BellDot,
  BookMarked,
  BookOpen,
  Bot as BotIcon,
  Box,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  Dna,
  GitBranch,
  Hash,
  Inbox,
  Kanban,
  KeyRound,
  Layers,
  Loader2,
  Moon,
  PauseCircle,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Radar,
  RefreshCw,
  Search,
  Server,
  Settings2,
  Sun,
  Trash2,
  Webhook,
  X,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { UpdateFooter } from "@/components/UpdateUI";
import { botEngineTag, parkStatusLine } from "@/lib/format";
import { missionTotal, useCockpit } from "@/lib/cockpit";
import {
  THEME_MODES,
  isDarkTheme,
  isKanbanSessionTitle,
  sortSessions,
  stripKanbanPrefix,
  useHespa,
} from "@/lib/store";
import type { ActiveView, Session, SessionStatus } from "@/lib/types";
import { cn } from "@/lib/utils";

const ROW_MENU_ITEM =
  "flex min-h-10 items-center gap-2 rounded-md px-2.5 py-1.5 text-[13px] outline-none hover:bg-accent focus:bg-accent cursor-pointer sm:min-h-8 sm:text-xs";

function StatusDot({ status, parkedTitle }: { status: SessionStatus; parkedTitle?: string }) {
  if (parkedTitle) {
    return (
      <span title={parkedTitle} className="inline-flex shrink-0">
        <PauseCircle className="h-3 w-3 text-amber-600 dark:text-amber-400" />
      </span>
    );
  }
  if (status === "running") {
    return <Loader2 className="h-3 w-3 shrink-0 animate-spin text-sky-400" />;
  }
  if (status === "waiting_permission") {
    return <span className="h-2 w-2 shrink-0 rounded-full bg-amber-400" />;
  }
  if (status === "error") {
    return <span className="h-2 w-2 shrink-0 rounded-full bg-destructive" />;
  }
  if (status === "done") {
    return <span className="h-2 w-2 shrink-0 rounded-full bg-emerald-500" />;
  }
  return <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-muted-foreground/45" />;
}

/** Small neutral tag for shipped-but-experimental features (Playbooks, Evolution, War-Rooms). */
function ExperimentalTag() {
  return (
    <span
      title="Experimental: behavior may change"
      className="shrink-0 rounded border border-border px-[3px] text-[8px] font-medium uppercase leading-[14px] tracking-wide text-muted-foreground"
    >
      <span aria-hidden>exp</span>
      <span className="sr-only">(experimental)</span>
    </span>
  );
}

const WORKSPACE_NAV: { id: ActiveView; label: string; icon: typeof Kanban; experimental?: boolean }[] = [
  { id: "kanban", label: "Kanban", icon: Kanban },
  { id: "playbooks", label: "Playbooks", icon: BookMarked, experimental: true },
  { id: "memory", label: "Memory", icon: Brain },
  { id: "jobs", label: "Routines", icon: Clock },
  { id: "hooks", label: "Hooks", icon: Webhook },
  { id: "library", label: "Library", icon: Layers },
  { id: "knowledge", label: "Docs", icon: BookOpen },
  { id: "audit", label: "Audit", icon: Activity },
  { id: "quota", label: "Quota", icon: BarChart3 },
];

const NAV_BUTTON =
  "flex min-h-9 min-w-0 items-center justify-between gap-1 rounded-md px-1.5 py-1.5 text-xs font-medium transition-colors cursor-pointer sm:min-h-0";

/** "Needs you" + "Running" entries with live counts (own component: the cockpit context
 * updates often while Mission Control polls, the rest of the sidebar should not re-render). */
function CockpitNav() {
  const { activeView, setActiveView, sessionsByBot } = useHespa();
  const { needsYou, mission } = useCockpit();
  const waiting = needsYou?.items.length ?? 0;
  const urgent = needsYou?.items.filter((i) => i.urgency === "high").length ?? 0;
  // Mission Control is only polled while visible; fall back to live session statuses.
  const running =
    activeView === "mission_control" && mission
    ? missionTotal(mission)
    : Object.values(sessionsByBot)
        .flat()
        .filter((s) => s.status === "running" || s.status === "waiting_permission").length;

  const entries = [
    {
      id: "needs_you" as const,
      label: "Needs you",
      icon: BellDot,
      count: waiting,
      highlight: urgent > 0,
      title:
        waiting > 0
          ? `${waiting} waiting${urgent > 0 ? ` · ${urgent} blocking an agent` : ""}`
          : "Nothing needs you",
    },
    {
      id: "mission_control" as const,
      label: "Running",
      icon: Radar,
      count: running,
      highlight: false,
      title: "Mission Control: everything running right now",
    },
  ];

  return (
    <>
      {entries.map((item) => {
        const Icon = item.icon;
        const isActive = activeView === item.id;
        return (
          <button
            key={item.id}
            type="button"
            onClick={() => setActiveView(item.id)}
            title={item.title}
            className={cn(
              NAV_BUTTON,
              isActive
                ? "bg-sidebar-accent text-sidebar-accent-foreground"
                : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
            )}
          >
            <span className="flex min-w-0 items-center gap-1.5">
              <Icon className="h-3.5 w-3.5 shrink-0" />
              <span className="truncate">{item.label}</span>
            </span>
            {item.count > 0 && (
              <span
                className={cn(
                  "rounded-full px-1.5 font-mono text-[10px] font-semibold tabular-nums",
                  item.highlight
                    ? "bg-amber-500/20 text-amber-700 dark:text-amber-400"
                    : "bg-primary/15 text-foreground"
                )}
              >
                {item.count}
              </span>
            )}
          </button>
        );
      })}
    </>
  );
}

export function SidebarContent() {
  const {
    hostName,
    theme,
    toggleTheme,
    setPaletteOpen,
    setInboxOpen,
    setSearchOpen,
    postfach,
    proposals,
    pairingCodes,
    botSandboxes,
    hostAuthByHost,
    setCreateBotOpen,
    setEditingBot,
    deleteBot,
    renameSession,
    pinSession,
    archiveSession,
    deleteSession,
    openThreadModal,
    setCreateRoomOpen,
    setAddHostOpen,
    setEditingHost,
    confirmAction,
    bots,
    sessionsByBot,
    activeView,
    setActiveView,
    activeSessionId,
    activeRoomId,
    activeRemote,
    selectSession,
    selectRoom,
    selectRemoteBot,
    rooms,
    remoteHosts,
    remoteSessionsByBot,
    removeHost,
    sendFrame,
    kanbanOpenCount,
    evolutionOpen,
    setEvolutionOpen,
    evolutionSummary,
  } = useHespa();

  const [expandedKanban, setExpandedKanban] = useState<Record<string, boolean>>({});
  const [expandedArchive, setExpandedArchive] = useState<Record<string, boolean>>({});
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  /** Session whose row-actions menu is open (long-press on touch, right-click on desktop). */
  const [rowMenuId, setRowMenuId] = useState<string | null>(null);
  const longPressRef = useRef<{ timer: number; x: number; y: number; fired: boolean } | null>(
    null
  );

  const cancelLongPress = () => {
    if (longPressRef.current) window.clearTimeout(longPressRef.current.timer);
  };

  const longPressHandlers = (sessionId: string) => ({
    onTouchStart: (e: React.TouchEvent) => {
      const t = e.touches[0];
      cancelLongPress();
      const state = { timer: 0, x: t.clientX, y: t.clientY, fired: false };
      state.timer = window.setTimeout(() => {
        state.fired = true;
        navigator.vibrate?.(10);
        setRowMenuId(sessionId);
      }, 500);
      longPressRef.current = state;
    },
    onTouchMove: (e: React.TouchEvent) => {
      const st = longPressRef.current;
      const t = e.touches[0];
      if (st && (Math.abs(t.clientX - st.x) > 10 || Math.abs(t.clientY - st.y) > 10)) {
        cancelLongPress();
      }
    },
    onTouchEnd: (e: React.TouchEvent) => {
      cancelLongPress();
      // The finger lifting after a long-press must not also select the row.
      if (longPressRef.current?.fired) {
        e.preventDefault();
        longPressRef.current = null;
      }
    },
    onTouchCancel: cancelLongPress,
    onContextMenu: (e: React.MouseEvent) => {
      e.preventDefault();
      setRowMenuId(sessionId);
    },
  });

  const startRename = (sess: Session) => {
    setRenamingId(sess.id);
    setRenameDraft(sess.title || "");
  };

  const commitRename = (sessionId: string) => {
    const trimmed = renameDraft.trim();
    if (trimmed) {
      renameSession(sessionId, trimmed);
    }
    setRenamingId(null);
    setRenameDraft("");
  };

  const cancelRename = () => {
    setRenamingId(null);
    setRenameDraft("");
  };

  const renderSessionRow = (botId: string, sess: Session, inKanbanGroup: boolean) => {
    const isActive =
      activeView === "chat" && !activeRoomId && !activeRemote && activeSessionId === sess.id;
    const isMain = sess.kind === "main";
    const isRenaming = renamingId === sess.id;
    const rawTitle = sess.title || (isMain ? "Main" : "Thread");
    const displayTitle = inKanbanGroup ? stripKanbanPrefix(rawTitle) : rawTitle;

    if (isRenaming) {
      return (
        <div
          key={sess.id}
          className="flex min-h-8 items-center gap-1 rounded-md bg-sidebar-accent px-2 py-1"
        >
          <input
            type="text"
            value={renameDraft}
            autoFocus
            onChange={(e) => setRenameDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                commitRename(sess.id);
              } else if (e.key === "Escape") {
                e.preventDefault();
                cancelRename();
              }
            }}
            onBlur={() => commitRename(sess.id)}
            aria-label="Rename thread"
            className="min-w-0 flex-1 rounded bg-background px-1.5 py-0.5 text-[12.5px] text-foreground outline-none ring-1 ring-ring"
          />
          <button
            type="button"
            onMouseDown={(e) => {
              e.preventDefault();
              commitRename(sess.id);
            }}
            title="Save title"
            aria-label="Save title"
            className="rounded p-0.5 text-emerald-400 hover:bg-background/60 cursor-pointer"
          >
            <Check className="h-3 w-3" />
          </button>
          <button
            type="button"
            onMouseDown={(e) => {
              e.preventDefault();
              cancelRename();
            }}
            title="Cancel rename"
            aria-label="Cancel rename"
            className="rounded p-0.5 text-muted-foreground hover:bg-background/60 hover:text-foreground cursor-pointer"
          >
            <X className="h-3 w-3" />
          </button>
        </div>
      );
    }

    return (
      <div
        key={sess.id}
        className={cn(
          "group relative flex min-h-9 w-full items-center justify-between gap-1 rounded-md px-2 py-1.5 text-[13px] transition-colors sm:min-h-0",
          inKanbanGroup || sess.archived ? "pl-3.5" : "",
          isActive
            ? "bg-sidebar-accent text-sidebar-accent-foreground font-medium"
            : sess.archived
              ? "text-muted-foreground/70 hover:bg-sidebar-accent/50 hover:text-foreground"
              : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
        )}
      >
        <button
          type="button"
          onClick={() => selectSession(botId, sess.id)}
          title={rawTitle}
          className="touch-longpress flex min-w-0 flex-1 items-center gap-1.5 text-left cursor-pointer"
          {...longPressHandlers(sess.id)}
        >
          <StatusDot
            status={sess.status}
            parkedTitle={sess.parked ? parkStatusLine(sess.parked) : undefined}
          />
          {sess.pinned && <Pin className="h-3 w-3 shrink-0 text-amber-400" />}
          {sess.worktree_path && <GitBranch className="h-3 w-3 shrink-0 text-sky-400" />}
          <span className="truncate">{displayTitle}</span>
        </button>

        <div className="flex shrink-0 items-center gap-0.5">
          {sess.unread_count > 0 && (
            <span className="rounded-full bg-primary px-1.5 py-0.2 font-mono text-[10px] font-semibold text-primary-foreground tabular-nums group-hover:hidden">
              {sess.unread_count}
            </span>
          )}
          <div className="touch-visible hidden items-center gap-0.5 group-hover:flex group-focus-within:flex">
            {!sess.archived && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  pinSession(sess.id, !sess.pinned);
                }}
                title={sess.pinned ? "Unpin thread" : "Pin thread"}
                aria-label={sess.pinned ? `Unpin ${rawTitle}` : `Pin ${rawTitle}`}
                className="rounded p-1 text-muted-foreground hover:bg-background/70 hover:text-foreground cursor-pointer"
              >
                {sess.pinned ? <PinOff className="h-3 w-3" /> : <Pin className="h-3 w-3" />}
              </button>
            )}
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                startRename(sess);
              }}
              title="Rename thread"
              aria-label={`Rename ${rawTitle}`}
              className="rounded p-1 text-muted-foreground hover:bg-background/70 hover:text-foreground cursor-pointer"
            >
              <Pencil className="h-3 w-3" />
            </button>
            {!isMain && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  archiveSession(sess.id, !sess.archived);
                }}
                title={sess.archived ? "Restore thread" : "Archive thread"}
                aria-label={sess.archived ? `Restore ${rawTitle}` : `Archive ${rawTitle}`}
                className="rounded p-1 text-muted-foreground hover:bg-background/70 hover:text-foreground cursor-pointer"
              >
                {sess.archived ? (
                  <ArchiveRestore className="h-3 w-3" />
                ) : (
                  <Archive className="h-3 w-3" />
                )}
              </button>
            )}
            {!isMain && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  confirmAction({
                    title: `Delete Thread "${rawTitle}"`,
                    description: "Delete this thread and its stored message history?",
                    confirmLabel: "Delete Thread",
                    destructive: true,
                    onConfirm: () => deleteSession(sess.id),
                  });
                }}
                title="Delete thread"
                aria-label={`Delete ${rawTitle}`}
                className="rounded p-1 text-muted-foreground hover:bg-destructive/15 hover:text-destructive cursor-pointer"
              >
                <Trash2 className="h-3 w-3" />
              </button>
            )}
          </div>
        </div>

        <DropdownMenu.Root
          open={rowMenuId === sess.id}
          onOpenChange={(open) => setRowMenuId(open ? sess.id : null)}
        >
          <DropdownMenu.Trigger asChild>
            <span aria-hidden="true" className="pointer-events-none absolute right-2 top-1/2 h-0 w-0" />
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content
              align="end"
              sideOffset={6}
              collisionPadding={8}
              className="z-50 min-w-[180px] rounded-lg border border-border bg-popover p-1 text-popover-foreground shadow-xl"
            >
              <DropdownMenu.Label className="truncate px-2.5 py-1.5 text-[11px] text-muted-foreground">
                {rawTitle}
              </DropdownMenu.Label>
              {!sess.archived && (
                <DropdownMenu.Item
                  onSelect={() => pinSession(sess.id, !sess.pinned)}
                  className={ROW_MENU_ITEM}
                >
                  {sess.pinned ? <PinOff className="h-3.5 w-3.5" /> : <Pin className="h-3.5 w-3.5" />}
                  {sess.pinned ? "Unpin" : "Pin"}
                </DropdownMenu.Item>
              )}
              <DropdownMenu.Item onSelect={() => startRename(sess)} className={ROW_MENU_ITEM}>
                <Pencil className="h-3.5 w-3.5" />
                Rename
              </DropdownMenu.Item>
              {!isMain && (
                <DropdownMenu.Item
                  onSelect={() => archiveSession(sess.id, !sess.archived)}
                  className={ROW_MENU_ITEM}
                >
                  {sess.archived ? (
                    <ArchiveRestore className="h-3.5 w-3.5" />
                  ) : (
                    <Archive className="h-3.5 w-3.5" />
                  )}
                  {sess.archived ? "Restore" : "Archive"}
                </DropdownMenu.Item>
              )}
              {!isMain && (
                <DropdownMenu.Item
                  onSelect={() =>
                    confirmAction({
                      title: `Delete Thread "${rawTitle}"`,
                      description: "Delete this thread and its stored message history?",
                      confirmLabel: "Delete Thread",
                      destructive: true,
                      onConfirm: () => deleteSession(sess.id),
                    })
                  }
                  className={cn(ROW_MENU_ITEM, "text-destructive hover:bg-destructive/10")}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  Delete
                </DropdownMenu.Item>
              )}
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
      </div>
    );
  };

  const evolutionBadge =
    evolutionSummary.pending_candidates + evolutionSummary.frontier_variants;

  const unreadInbox =
    postfach.filter((x) => !x.read).length +
    proposals.filter((p) => p.status === "pending").length +
    pairingCodes.length;

  return (
    <div className="safe-top safe-bottom flex h-full flex-col bg-sidebar text-sidebar-foreground select-none">
      {/* Top Brand Bar */}
      <div className="flex h-12 shrink-0 items-center justify-between gap-2 border-b border-sidebar-border px-3">
        <button
          type="button"
          onClick={() => setActiveView("chat")}
          className="flex min-w-0 items-center gap-2 rounded-md py-1 text-left transition-opacity hover:opacity-85 cursor-pointer"
        >
          <HespaMark className="h-6 w-6 text-foreground" />
          <span className="text-[13.5px] font-semibold tracking-tight text-foreground">
            hespa
          </span>
          {hostName && (
            <span className="truncate font-mono text-[11px] text-muted-foreground">
              @{hostName}
            </span>
          )}
        </button>

        <div className="flex shrink-0 items-center gap-0.5 sm:gap-1">
          <Button
            variant="ghost"
            size="icon"
            onClick={() => setSearchOpen(true)}
            title="Search transcript history"
            aria-label="Search transcript history"
          >
            <Search className="h-3.5 w-3.5" />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            onClick={toggleTheme}
            title={`Theme: ${THEME_MODES.find((t) => t.id === theme)?.label ?? theme} (click to cycle)`}
            aria-label="Cycle theme"
          >
            {isDarkTheme(theme) ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
          </Button>
          <Button
            variant="ghost"
            size="xs"
            onClick={() => setPaletteOpen(true)}
            title="Command palette (Cmd+K)"
            className="h-7 border border-border bg-background/60 px-1.5 font-mono text-[11px] text-muted-foreground hover:text-foreground"
          >
            ⌘K
          </Button>
          <Button
            variant="ghost"
            size="icon"
            onClick={() => setInboxOpen(true)}
            title="Inbox & Proposals"
            aria-label="Inbox"
            className="relative"
          >
            <Inbox className="h-3.5 w-3.5" />
            {unreadInbox > 0 && (
              <span className="absolute -right-0.5 -top-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-primary px-1 font-mono text-[10px] font-semibold text-primary-foreground tabular-nums">
                {unreadInbox}
              </span>
            )}
          </Button>
        </div>
      </div>

      {/* Quick Create Row */}
      <div className="grid shrink-0 grid-cols-3 gap-1.5 border-b border-sidebar-border p-2.5">
        <Button
          variant="outline"
          size="xs"
          onClick={() => setCreateBotOpen(true)}
          className="h-8 bg-background/50 font-sans text-xs font-medium sm:h-7"
        >
          <Plus className="h-3 w-3" />
          Bot
        </Button>
        <Button
          variant="outline"
          size="xs"
          onClick={() => openThreadModal("thread", false)}
          className="h-8 bg-background/50 font-sans text-xs font-medium sm:h-7"
        >
          <Plus className="h-3 w-3" />
          Thread
        </Button>
        <Button
          variant="outline"
          size="xs"
          onClick={() => openThreadModal("thread", true)}
          title="New Git Worktree thread"
          className="h-8 bg-background/50 font-sans text-xs font-medium sm:h-7"
        >
          <GitBranch className="h-3 w-3" />
          WT
        </Button>
      </div>

      {/* Scrollable Tree: Bots, Rooms, Remote Hosts */}
      <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2.5 space-y-4">
        {/* Bots */}
        <div>
          <div className="flex items-center justify-between px-2 pb-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
            <span>Bots</span>
            <span className="font-mono text-[11px] tabular-nums">{bots.length}</span>
          </div>
          {bots.length === 0 ? (
            <div className="px-2 py-1.5 text-xs text-muted-foreground">
              No bots yet. Click <span className="font-medium text-foreground">+ Bot</span>.
            </div>
          ) : (
            <div className="space-y-2">
              {bots.map((bot) => {
                const sessions = sessionsByBot[bot.id] || [];
                const sandbox = botSandboxes[bot.id];
                const isSandboxed = Boolean(sandbox && sandbox.mode !== "off");
                return (
                  <div key={bot.id} className="space-y-0.5">
                    <div className="group flex items-center justify-between gap-1.5 px-2 py-1">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <BotIcon className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                        <span className="truncate text-[13px] font-medium text-foreground">
                          {bot.name}
                        </span>
                      </div>
                      <div className="flex shrink-0 items-center gap-1">
                        {isSandboxed && sandbox && (
                          <Badge
                            variant="secondary"
                            title={`Sandboxed (${sandbox.mode}${sandbox.image ? ` · ${sandbox.image}` : ""}${sandbox.network_none ? " · --network none" : ""})`}
                            className="border-border bg-secondary px-1.5 py-0 text-[10px] text-foreground"
                          >
                            <Box className="h-2.5 w-2.5 text-muted-foreground" />
                            {sandbox.mode}
                          </Badge>
                        )}
                        <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                          {botEngineTag(bot)}
                        </Badge>
                        <button
                          type="button"
                          onClick={() => setEditingBot(bot)}
                          title={`Edit ${bot.name}`}
                          aria-label={`Edit bot ${bot.name}`}
                          className="touch-visible rounded p-1 text-muted-foreground opacity-100 transition-opacity hover:bg-sidebar-accent hover:text-foreground sm:opacity-0 sm:group-hover:opacity-100 focus:opacity-100 cursor-pointer"
                        >
                          <Settings2 className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          onClick={() =>
                            confirmAction({
                              title: `Delete Bot "${bot.name}"`,
                              description: `Delete bot "${bot.name}" and all of its stored sessions? Files in "${bot.workspace_path}" on disk will not be removed.`,
                              confirmLabel: "Delete Bot",
                              destructive: true,
                              onConfirm: () => deleteBot(bot.id),
                            })
                          }
                          title={`Delete ${bot.name}`}
                          aria-label={`Delete bot ${bot.name}`}
                          className="touch-visible rounded p-1 text-muted-foreground opacity-100 transition-opacity hover:bg-destructive/15 hover:text-destructive sm:opacity-0 sm:group-hover:opacity-100 focus:opacity-100 cursor-pointer"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                    <div className="space-y-0.5 pl-2">
                      {(() => {
                        const sorted = sortSessions(sessions);
                        const regularActive: Session[] = [];
                        const kanbanActive: Session[] = [];
                        const archived: Session[] = [];
                        for (const s of sorted) {
                          if (s.kind === "main") {
                            regularActive.push(s);
                          } else if (s.archived) {
                            archived.push(s);
                          } else if (isKanbanSessionTitle(s.title)) {
                            kanbanActive.push(s);
                          } else {
                            regularActive.push(s);
                          }
                        }
                        const kanbanUnread = kanbanActive.reduce(
                          (acc, s) => acc + (s.unread_count || 0),
                          0
                        );
                        const kanbanRunning = kanbanActive.some(
                          (s) => s.status === "running" || s.status === "waiting_permission"
                        );
                        const kanbanOpen = Boolean(expandedKanban[bot.id]);
                        const archiveOpen = Boolean(expandedArchive[bot.id]);

                        return (
                          <>
                            {regularActive.map((sess) => renderSessionRow(bot.id, sess, false))}

                            {kanbanActive.length > 0 && (
                              <div className="pt-0.5">
                                <button
                                  type="button"
                                  onClick={() =>
                                    setExpandedKanban((prev) => ({
                                      ...prev,
                                      [bot.id]: !prev[bot.id],
                                    }))
                                  }
                                  className="flex w-full items-center justify-between gap-1.5 rounded-md px-2 py-1 text-left text-[12px] font-medium text-muted-foreground transition-colors hover:bg-sidebar-accent/50 hover:text-foreground cursor-pointer"
                                >
                                  <span className="flex min-w-0 items-center gap-1.5">
                                    {kanbanOpen ? (
                                      <ChevronDown className="h-3 w-3 shrink-0" />
                                    ) : (
                                      <ChevronRight className="h-3 w-3 shrink-0" />
                                    )}
                                    <span>Kanban</span>
                                    <span className="font-mono text-[10.5px] opacity-75 tabular-nums">
                                      ({kanbanActive.length})
                                    </span>
                                  </span>
                                  <span className="flex shrink-0 items-center gap-1">
                                    {kanbanRunning && (
                                      <Loader2 className="h-3 w-3 animate-spin text-sky-400" />
                                    )}
                                    {kanbanUnread > 0 && (
                                      <span className="rounded-full bg-primary px-1.5 py-0.2 font-mono text-[10px] font-semibold text-primary-foreground tabular-nums">
                                        {kanbanUnread}
                                      </span>
                                    )}
                                  </span>
                                </button>
                                {kanbanOpen && (
                                  <div className="mt-0.5 space-y-0.5">
                                    {kanbanActive.map((sess) =>
                                      renderSessionRow(bot.id, sess, true)
                                    )}
                                  </div>
                                )}
                              </div>
                            )}

                            {archived.length > 0 && (
                              <div className="pt-0.5">
                                <button
                                  type="button"
                                  onClick={() =>
                                    setExpandedArchive((prev) => ({
                                      ...prev,
                                      [bot.id]: !prev[bot.id],
                                    }))
                                  }
                                  className="flex w-full items-center justify-between gap-1.5 rounded-md px-2 py-1 text-left text-[12px] text-muted-foreground/80 transition-colors hover:bg-sidebar-accent/50 hover:text-foreground cursor-pointer"
                                >
                                  <span className="flex min-w-0 items-center gap-1.5">
                                    {archiveOpen ? (
                                      <ChevronDown className="h-3 w-3 shrink-0" />
                                    ) : (
                                      <ChevronRight className="h-3 w-3 shrink-0" />
                                    )}
                                    <span>Archive</span>
                                    <span className="font-mono text-[10.5px] opacity-75 tabular-nums">
                                      ({archived.length})
                                    </span>
                                  </span>
                                </button>
                                {archiveOpen && (
                                  <div className="mt-0.5 space-y-0.5">
                                    {archived.map((sess) =>
                                      renderSessionRow(
                                        bot.id,
                                        sess,
                                        isKanbanSessionTitle(sess.title)
                                      )
                                    )}
                                  </div>
                                )}
                              </div>
                            )}
                          </>
                        );
                      })()}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>

        {/* War-Rooms */}
        <div>
          <div className="flex items-center justify-between px-2 pb-1 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
            <span className="flex items-center gap-1.5">
              Rooms
              <ExperimentalTag />
            </span>
            <button
              type="button"
              onClick={() => setCreateRoomOpen(true)}
              className="rounded px-1.5 py-0.5 text-[11px] font-medium normal-case tracking-normal text-muted-foreground hover:bg-sidebar-accent hover:text-foreground cursor-pointer"
            >
              + Room
            </button>
          </div>
          {rooms.length === 0 ? (
            <div className="px-2 py-1 text-xs text-muted-foreground">No rooms</div>
          ) : (
            <div className="space-y-0.5">
              {rooms.map((r) => {
                const isActive = activeView === "chat" && activeRoomId === r.id;
                return (
                  <button
                    key={r.id}
                    type="button"
                    onClick={() => selectRoom(r.id)}
                    className={cn(
                      "flex min-h-9 w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-[13px] transition-colors cursor-pointer sm:min-h-0",
                      isActive
                        ? "bg-sidebar-accent text-sidebar-accent-foreground font-medium"
                        : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
                    )}
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      <Hash className="h-3.5 w-3.5 shrink-0" />
                      <span className="truncate">{r.name}</span>
                    </span>
                    <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                      {r.bot_ids.length}
                    </span>
                  </button>
                );
              })}
            </div>
          )}
        </div>

        {/* Remote Hosts */}
        <div>
          <div className="flex items-center justify-between px-2 pb-1 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
            <span>Remote Hosts</span>
            <div className="flex items-center gap-0.5">
              <button
                type="button"
                onClick={() => setAddHostOpen(true)}
                className="rounded px-1.5 py-0.5 text-[11px] font-medium normal-case tracking-normal text-muted-foreground hover:bg-sidebar-accent hover:text-foreground cursor-pointer"
              >
                + Host
              </button>
              <button
                type="button"
                onClick={() => sendFrame({ type: "list_remote_bots" })}
                title="Refresh remote hosts"
                aria-label="Refresh remote hosts"
                className="rounded p-1 text-muted-foreground hover:bg-sidebar-accent hover:text-foreground cursor-pointer"
              >
                <RefreshCw className="h-3 w-3" />
              </button>
            </div>
          </div>
          {remoteHosts.length === 0 ? (
            <div className="px-2 py-1 text-xs text-muted-foreground">No remote peers</div>
          ) : (
            <div className="space-y-1.5">
              {remoteHosts.map((rh) => {
                const hName = rh.host.name || rh.host.tailscale_name || "peer";
                return (
                  <div key={rh.host.id} className="space-y-0.5">
                    <div className="group flex items-center justify-between gap-1 px-2 py-0.5 text-xs">
                      <span className="flex min-w-0 items-center gap-1.5 font-medium text-foreground">
                        <Server className="h-3 w-3 shrink-0 text-muted-foreground" />
                        <span className="truncate">{hName}</span>
                      </span>
                      <div className="flex shrink-0 items-center gap-1.5">
                        <span
                          title={rh.connected ? "Connected" : "Offline"}
                          className={cn(
                            "h-1.5 w-1.5 rounded-full",
                            rh.connected ? "bg-emerald-500" : "bg-muted-foreground/40"
                          )}
                        />
                        <button
                          type="button"
                          onClick={() => setEditingHost(rh.host)}
                          title={
                            hostAuthByHost[rh.host.id]
                              ? `Edit Auth Env (${hostAuthByHost[rh.host.id]})`
                              : `Set Auth Token Env for ${hName}`
                          }
                          aria-label={`Edit auth for remote host ${hName}`}
                          className={cn(
                            "touch-visible rounded p-0.5 transition-opacity hover:bg-sidebar-accent hover:text-foreground cursor-pointer",
                            hostAuthByHost[rh.host.id]
                              ? "text-foreground opacity-100"
                              : "text-muted-foreground opacity-100 sm:opacity-0 sm:group-hover:opacity-100 focus:opacity-100"
                          )}
                        >
                          <KeyRound className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          onClick={() =>
                            confirmAction({
                              title: `Remove Host "${hName}"`,
                              description: `Disconnect and remove remote peer "${hName}" (${rh.host.ws_url})?`,
                              confirmLabel: "Remove Host",
                              destructive: true,
                              onConfirm: () => removeHost(rh.host.id),
                            })
                          }
                          title={`Remove remote host ${hName}`}
                          aria-label={`Remove remote host ${hName}`}
                          className="touch-visible rounded p-0.5 text-muted-foreground opacity-100 transition-opacity hover:bg-destructive/15 hover:text-destructive sm:opacity-0 sm:group-hover:opacity-100 focus:opacity-100 cursor-pointer"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                    {rh.bots.map((rb) => {
                      const isBotActive =
                        activeView === "chat" &&
                        activeRemote?.hostName === hName &&
                        activeRemote?.botId === rb.id;
                      const rSessions = remoteSessionsByBot[`${hName}:${rb.id}`] || [];
                      return (
                        <div key={rb.id} className="space-y-0.5">
                          <button
                            type="button"
                            onClick={() => selectRemoteBot(hName, rb.id, rb.name)}
                            className={cn(
                              "flex min-h-8 w-full items-center justify-between gap-2 rounded-md pl-5 pr-2 py-1 text-left text-[12.5px] transition-colors cursor-pointer sm:min-h-0",
                              isBotActive && !activeRemote?.sessionId
                                ? "bg-sidebar-accent text-sidebar-accent-foreground font-medium"
                                : isBotActive
                                  ? "text-foreground font-medium"
                                  : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
                            )}
                          >
                            <span className="truncate">{rb.name}</span>
                            <Badge variant="outline" className="px-1 py-0 text-[9.5px]">
                              {botEngineTag(rb)}
                            </Badge>
                          </button>
                          {isBotActive && rSessions.length > 0 && (
                            <div className="space-y-0.5 pl-6">
                              {rSessions.map((rs) => {
                                const isSessActive = activeRemote?.sessionId === rs.id;
                                const label = rs.title || (rs.kind === "main" ? "Main" : "Thread");
                                return (
                                  <button
                                    key={rs.id}
                                    type="button"
                                    onClick={() =>
                                      selectRemoteBot(hName, rb.id, rb.name, rs.id, label)
                                    }
                                    className={cn(
                                      "flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-xs transition-colors cursor-pointer",
                                      isSessActive
                                        ? "bg-sidebar-accent text-sidebar-accent-foreground font-medium"
                                        : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
                                    )}
                                  >
                                    <StatusDot status={rs.status} />
                                    <span className="truncate">{label}</span>
                                  </button>
                                );
                              })}
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Workspace Panels Dock */}
      <nav
        aria-label="Workspace views"
        className="grid shrink-0 grid-cols-2 gap-1 border-t border-sidebar-border p-2"
      >
        <CockpitNav />
        {WORKSPACE_NAV.map((item) => {
          const Icon = item.icon;
          const isActive = activeView === item.id;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => setActiveView(item.id)}
              className={cn(
                "flex min-h-9 min-w-0 items-center justify-between gap-1 rounded-md px-1.5 py-1.5 text-xs font-medium transition-colors cursor-pointer sm:min-h-0",
                isActive
                  ? "bg-sidebar-accent text-sidebar-accent-foreground"
                  : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
              )}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Icon className="h-3.5 w-3.5 shrink-0" />
                <span className="truncate">{item.label}</span>
                {item.experimental && <ExperimentalTag />}
              </span>
              {item.id === "kanban" && kanbanOpenCount > 0 && (
                <span className="rounded-full bg-primary/15 px-1.5 font-mono text-[10px] font-semibold text-foreground tabular-nums">
                  {kanbanOpenCount}
                </span>
              )}
            </button>
          );
        })}
        <button
          type="button"
          onClick={() => setEvolutionOpen(true)}
          title={
            evolutionBadge > 0
              ? `Evolution (${evolutionSummary.pending_candidates} pending · ${evolutionSummary.frontier_variants} frontier)`
              : "Hespa Evolution (Skills & Code Archive)"
          }
          className={cn(
            "flex min-h-9 min-w-0 items-center justify-between gap-1 rounded-md px-1.5 py-1.5 text-xs font-medium transition-colors cursor-pointer sm:min-h-0",
            evolutionOpen
              ? "bg-sidebar-accent text-sidebar-accent-foreground"
              : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
          )}
        >
          <span className="flex min-w-0 items-center gap-1.5">
            <Dna className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate">Evolution</span>
            <ExperimentalTag />
          </span>
          {evolutionBadge > 0 && (
            <span className="rounded-full bg-primary/15 px-1.5 font-mono text-[10px] font-semibold text-foreground tabular-nums">
              {evolutionBadge}
            </span>
          )}
        </button>
      </nav>
      <UpdateFooter />
    </div>
  );
}
