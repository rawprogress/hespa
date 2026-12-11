import { useRef, useState, type ReactNode } from "react";
import * as DropdownMenu from "@radix-ui/react-dropdown-menu";
import { BotAvatar } from "@/components/BotAvatar";
import { HespaMark } from "@/components/HespaMark";
import { Collapsible } from "@/components/motion/Collapsible";
import { ExitRows } from "@/components/motion/ExitRows";
import { Glide } from "@/components/motion/Glide";
import {
  Activity,
  Archive,
  ArchiveRestore,
  BarChart3,
  BellDot,
  BookMarked,
  BookOpen,
  Box,
  Brain,
  Check,
  ChevronRight,
  Clock,
  Dna,
  GitBranch,
  Hash,
  Inbox,
  Kanban,
  Keyboard,
  KeyRound,
  Layers,
  Loader2,
  Monitor,
  Moon,
  MoreHorizontal,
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
  Smartphone,
  Sun,
  Trash2,
  Users,
  Webhook,
  X,
} from "lucide-react";
import { UpdateFooter } from "@/components/UpdateUI";
import { MENU_CONTENT, MENU_ITEM, MENU_ITEM_DANGER, MENU_LABEL, MENU_SEPARATOR } from "@/components/ui/menu";
import { botEngineTag, parkStatusLine } from "@/lib/format";
import { missionTotal, useCockpit } from "@/lib/cockpit";
import { isMacPlatform } from "@/lib/shortcuts";
import {
  THEME_MODES,
  isKanbanSessionTitle,
  sortSessions,
  stripKanbanPrefix,
  useHespa,
} from "@/lib/store";
import type { ActiveView, Session, SessionStatus } from "@/lib/types";
import { cn } from "@/lib/utils";

/** Status glyph in front of a thread: running spinner, waiting / error / done dots. */
const sessionKey = (s: Session) => s.id;

function StatusDot({ status, parkedTitle }: { status: SessionStatus; parkedTitle?: string }) {
  if (parkedTitle) {
    return (
      <span title={parkedTitle} className="inline-flex w-3 shrink-0 justify-center">
        <PauseCircle className="h-3 w-3 text-warning" />
      </span>
    );
  }
  if (status === "running") {
    return (
      <span title="Running" className="inline-flex w-3 shrink-0 justify-center">
        <Loader2 className="h-3 w-3 animate-spin text-signal" />
      </span>
    );
  }
  const dot =
    status === "waiting_permission"
      ? "h-1.5 w-1.5 bg-warning ring-2 ring-warning/20"
      : status === "error"
        ? "h-1.5 w-1.5 bg-destructive"
        : status === "done"
          ? "h-1.5 w-1.5 bg-success/80"
          : "h-1 w-1 bg-subtle-foreground/60";
  const label =
    status === "waiting_permission"
      ? "Waiting for you"
      : status === "error"
        ? "Error"
        : status === "done"
          ? "Done"
          : undefined;
  return (
    <span title={label} className="inline-flex w-3 shrink-0 items-center justify-center">
      <span className={cn("rounded-full transition-colors duration-300", dot)} />
    </span>
  );
}

/** Small neutral tag for shipped-but-experimental features (Playbooks, Evolution, War-Rooms). */
function ExperimentalTag() {
  return (
    <span
      title="Experimental: behavior may change"
      className="shrink-0 rounded-[4px] bg-accent px-1 text-[10px] font-medium leading-4 text-subtle-foreground"
    >
      <span aria-hidden>Beta</span>
      <span className="sr-only">(experimental)</span>
    </span>
  );
}

/** Count pill at the end of a navigation row. */
/** Count badge on a nav row. Hidden from assistive tech: the row describes its count
 * (`countLabel`), so its name stays stable ("Needs you") while the number changes. */
function NavCount({ value, tone = "neutral" }: { value: number; tone?: "neutral" | "signal" | "warning" }) {
  return (
    <span
      aria-hidden
      className={cn(
        "ml-auto inline-flex h-[18px] min-w-[18px] shrink-0 items-center justify-center rounded-full px-1.5 text-2xs font-medium tabular-nums",
        tone === "warning"
          ? "bg-warning-soft text-warning"
          : tone === "signal"
            ? "bg-signal-soft text-signal"
            : "text-muted-foreground"
      )}
    >
      {value}
    </span>
  );
}

const ROW =
  "group relative flex min-h-10 w-full min-w-0 items-center gap-2 rounded-md px-2 text-left text-sm transition-colors duration-100 cursor-pointer lg:min-h-[30px]";
// Hover and active backgrounds are drawn by the gliding highlights in the nav (see
// components/motion/Glide.tsx); rows only change their text colour.
const ROW_IDLE = "text-muted-foreground hover:text-foreground";
const ROW_ACTIVE = "font-medium text-sidebar-accent-foreground";
/** Hover highlight that glides between rows. */
const GLIDE_HOVER = "rounded-md bg-sidebar-accent/70";
/** Current-item highlight with the accent bar; slides when the selection moves. */
const GLIDE_ACTIVE =
  "rounded-md bg-sidebar-accent before:absolute before:inset-y-2 before:left-0 before:w-0.5 before:rounded-full before:bg-signal";

/** A top-level destination (view or overlay) in the sidebar. */
function NavItem({
  icon: Icon,
  label,
  active,
  onClick,
  title,
  trailing,
  countLabel,
}: {
  icon: typeof Kanban;
  label: string;
  active?: boolean;
  onClick: () => void;
  title?: string;
  trailing?: ReactNode;
  /** Spoken description of a count badge in `trailing` (e.g. "3 waiting"). */
  countLabel?: string;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      data-tip={title}
      aria-description={countLabel}
      aria-current={active ? "page" : undefined}
      data-glide=""
      data-active={active || undefined}
      className={cn(ROW, active ? ROW_ACTIVE : ROW_IDLE)}
    >
      <Icon
        aria-hidden
        className={cn(
          "h-4 w-4 shrink-0",
          active ? "text-foreground" : "text-subtle-foreground group-hover:text-muted-foreground"
        )}
      />
      <span className="min-w-0 truncate">{label}</span>
      {trailing}
    </button>
  );
}

/** Section heading inside the sidebar (sentence case, quiet), with optional actions. */
function SectionHeader({ children, actions }: { children: ReactNode; actions?: ReactNode }) {
  return (
    <div className="flex h-8 items-center justify-between gap-2 pl-2 pr-1 pt-2">
      <span className="flex min-w-0 items-center gap-1.5 text-2xs font-medium text-subtle-foreground">
        {children}
      </span>
      {actions && <span className="flex shrink-0 items-center">{actions}</span>}
    </div>
  );
}

const HEADER_ICON_BTN =
  "hespa-press inline-flex h-8 w-8 items-center justify-center rounded-md text-subtle-foreground hover:bg-sidebar-accent hover:text-foreground cursor-pointer lg:h-6 lg:w-6";
const FOOTER_ICON_BTN =
  "hespa-press inline-flex h-9 w-9 items-center justify-center rounded-md text-subtle-foreground hover:bg-sidebar-accent hover:text-foreground cursor-pointer lg:h-7 lg:w-7";

const WORKSPACE_NAV: { id: ActiveView; label: string; icon: typeof Kanban; experimental?: boolean }[] = [
  { id: "playbooks", label: "Playbooks", icon: BookMarked, experimental: true },
  { id: "memory", label: "Memory", icon: Brain },
  { id: "knowledge", label: "Docs", icon: BookOpen },
  { id: "library", label: "Library", icon: Layers },
  { id: "jobs", label: "Routines", icon: Clock },
  { id: "hooks", label: "Hooks", icon: Webhook },
  { id: "audit", label: "Audit", icon: Activity },
  { id: "quota", label: "Quota", icon: BarChart3 },
];

const WORKSPACE_OPEN_KEY = "hespa-sidebar-workspace-open";

function loadWorkspaceOpen(): boolean {
  try {
    return window.localStorage.getItem(WORKSPACE_OPEN_KEY) !== "0";
  } catch {
    return true;
  }
}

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

  return (
    <>
      <NavItem
        icon={BellDot}
        label="Needs you"
        active={activeView === "needs_you"}
        onClick={() => setActiveView("needs_you")}
        title={
          waiting > 0
            ? `${waiting} waiting${urgent > 0 ? ` · ${urgent} blocking an agent` : ""}`
            : "Nothing needs you"
        }
        trailing={waiting > 0 ? <NavCount value={waiting} tone={urgent > 0 ? "warning" : "neutral"} /> : null}
        countLabel={waiting > 0 ? `${waiting} waiting${urgent > 0 ? `, ${urgent} blocking an agent` : ""}` : undefined}
      />
      <NavItem
        icon={Radar}
        label="Running"
        active={activeView === "mission_control"}
        onClick={() => setActiveView("mission_control")}
        title="Mission Control: everything running right now"
        trailing={running > 0 ? <NavCount value={running} tone="signal" /> : null}
        countLabel={running > 0 ? `${running} running` : undefined}
      />
    </>
  );
}

/** Navigation: areas, bots and their threads, rooms and remote hosts. `controls` are the
 * panel's pin / close buttons, shown in the header row. */
export function SidebarContent({ controls }: { controls?: ReactNode }) {
  const {
    hostName,
    theme,
    toggleTheme,
    setPaletteOpen,
    setInboxOpen,
    inboxOpen,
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
    setShortcutsOpen,
    remote,
  } = useHespa();

  const [expandedKanban, setExpandedKanban] = useState<Record<string, boolean>>({});
  const [expandedArchive, setExpandedArchive] = useState<Record<string, boolean>>({});
  const [workspaceOpen, setWorkspaceOpen] = useState(loadWorkspaceOpen);
  const navRef = useRef<HTMLElement | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  /** Session whose row-actions menu is open (long-press on touch, right-click on desktop). */
  const [rowMenuId, setRowMenuId] = useState<string | null>(null);
  const longPressRef = useRef<{ timer: number; x: number; y: number; fired: boolean } | null>(
    null
  );
  const mac = isMacPlatform();

  const toggleWorkspace = () => {
    const next = !workspaceOpen;
    setWorkspaceOpen(next);
    try {
      window.localStorage.setItem(WORKSPACE_OPEN_KEY, next ? "1" : "0");
    } catch {
      // Private mode: the choice just is not remembered.
    }
  };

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

  const requestDeleteSession = (sess: Session, rawTitle: string) =>
    confirmAction({
      title: `Delete Thread "${rawTitle}"`,
      description: "Delete this thread and its stored message history?",
      confirmLabel: "Delete Thread",
      destructive: true,
      onConfirm: () => deleteSession(sess.id),
    });

  const ROW_ACTION =
    "inline-flex h-7 w-7 items-center justify-center rounded-[5px] text-subtle-foreground hover:bg-background/70 hover:text-foreground cursor-pointer lg:h-5 lg:w-5";

  const renderSessionRow = (botId: string, sess: Session, inGroup: boolean) => {
    const isActive =
      activeView === "chat" && !activeRoomId && !activeRemote && activeSessionId === sess.id;
    const isMain = sess.kind === "main";
    const isRenaming = renamingId === sess.id;
    const rawTitle = sess.title || (isMain ? "Main" : "Thread");
    const displayTitle = isKanbanSessionTitle(rawTitle) ? stripKanbanPrefix(rawTitle) : rawTitle;

    if (isRenaming) {
      return (
        <div
          key={sess.id}
          className={cn(
            "flex min-h-10 items-center gap-1 rounded-md bg-sidebar-accent py-1 pr-1 lg:min-h-[30px]",
            inGroup ? "pl-7" : "pl-5"
          )}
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
            className="h-6 min-w-0 flex-1 rounded-[5px] bg-background px-1.5 text-sm text-foreground outline-none ring-1 ring-ring"
          />
          <button
            type="button"
            onMouseDown={(e) => {
              e.preventDefault();
              commitRename(sess.id);
            }}
            data-tip="Save title"
            aria-label="Save title"
            className={cn(ROW_ACTION, "text-success")}
          >
            <Check className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onMouseDown={(e) => {
              e.preventDefault();
              cancelRename();
            }}
            data-tip="Cancel rename"
            aria-label="Cancel rename"
            className={ROW_ACTION}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      );
    }

    return (
      <div
        key={sess.id}
        data-glide=""
        data-active={isActive || undefined}
        className={cn(
          "hespa-enter-sm group relative flex min-h-10 w-full items-center gap-1 rounded-md pr-1 text-sm transition-colors duration-100 lg:min-h-[30px]",
          inGroup ? "pl-7" : "pl-5",
          isActive
            ? ROW_ACTIVE
            : sess.archived
              ? "text-subtle-foreground hover:text-foreground"
              : ROW_IDLE
        )}
      >
        <button
          type="button"
          onClick={() => selectSession(botId, sess.id)}
          title={rawTitle}
          className="touch-longpress flex min-h-10 min-w-0 flex-1 items-center gap-2 text-left cursor-pointer lg:min-h-[30px]"
          {...longPressHandlers(sess.id)}
        >
          <StatusDot
            status={sess.status}
            parkedTitle={sess.parked ? parkStatusLine(sess.parked) : undefined}
          />
          <span className="truncate">{displayTitle}</span>
          {sess.pinned && <Pin aria-label="Pinned" className="h-3 w-3 shrink-0 text-subtle-foreground" />}
          {sess.worktree_path && (
            <GitBranch aria-label="Worktree" className="h-3 w-3 shrink-0 text-subtle-foreground" />
          )}
        </button>

        <div className="flex shrink-0 items-center gap-px">
          {sess.unread_count > 0 && (
            <span className="inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-signal-soft px-1.5 text-2xs font-semibold text-signal tabular-nums lg:group-hover:hidden lg:group-focus-within:hidden">
              {sess.unread_count}
            </span>
          )}
          <div className="hidden items-center gap-px lg:group-hover:flex lg:group-focus-within:flex">
            {!sess.archived && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  pinSession(sess.id, !sess.pinned);
                }}
                data-tip={sess.pinned ? "Unpin thread" : "Pin thread"}
                aria-label={sess.pinned ? `Unpin ${rawTitle}` : `Pin ${rawTitle}`}
                className={ROW_ACTION}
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
              data-tip="Rename thread"
              aria-label={`Rename ${rawTitle}`}
              className={ROW_ACTION}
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
                data-tip={sess.archived ? "Restore thread" : "Archive thread"}
                aria-label={sess.archived ? `Restore ${rawTitle}` : `Archive ${rawTitle}`}
                className={ROW_ACTION}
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
                  requestDeleteSession(sess, rawTitle);
                }}
                data-tip="Delete thread"
                aria-label={`Delete ${rawTitle}`}
                className={cn(ROW_ACTION, "hover:bg-danger-soft hover:text-destructive")}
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
            <DropdownMenu.Content align="end" sideOffset={6} collisionPadding={8} className={MENU_CONTENT}>
              <DropdownMenu.Label className={MENU_LABEL}>{rawTitle}</DropdownMenu.Label>
              {!sess.archived && (
                <DropdownMenu.Item onSelect={() => pinSession(sess.id, !sess.pinned)} className={MENU_ITEM}>
                  {sess.pinned ? <PinOff /> : <Pin />}
                  {sess.pinned ? "Unpin" : "Pin"}
                </DropdownMenu.Item>
              )}
              <DropdownMenu.Item onSelect={() => startRename(sess)} className={MENU_ITEM}>
                <Pencil />
                Rename
              </DropdownMenu.Item>
              {!isMain && (
                <DropdownMenu.Item
                  onSelect={() => archiveSession(sess.id, !sess.archived)}
                  className={MENU_ITEM}
                >
                  {sess.archived ? <ArchiveRestore /> : <Archive />}
                  {sess.archived ? "Restore" : "Archive"}
                </DropdownMenu.Item>
              )}
              {!isMain && (
                <>
                  <DropdownMenu.Separator className={MENU_SEPARATOR} />
                  <DropdownMenu.Item
                    onSelect={() => requestDeleteSession(sess, rawTitle)}
                    className={MENU_ITEM_DANGER}
                  >
                    <Trash2 />
                    Delete
                  </DropdownMenu.Item>
                </>
              )}
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
      </div>
    );
  };

  /** Collapsible "Kanban (n)" / "Archive (n)" group under a bot. */
  const renderGroup = (
    label: string,
    items: Session[],
    open: boolean,
    onToggle: () => void,
    botId: string,
    extra?: ReactNode
  ) => (
    <div>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        data-glide=""
        className="relative flex min-h-10 w-full items-center gap-2 rounded-md pl-5 pr-1 text-left text-xs text-subtle-foreground transition-colors duration-100 hover:text-foreground cursor-pointer lg:min-h-7"
      >
        <ChevronRight
          aria-hidden
          className={cn("h-3 w-3 shrink-0 transition-transform duration-150", open && "rotate-90")}
        />
        <span>{label}</span>
        <span className="tabular-nums opacity-80">({items.length})</span>
        {extra}
      </button>
      <Collapsible open={open} innerClassName="space-y-px">
        <ExitRows items={items} getKey={sessionKey} render={(sess) => renderSessionRow(botId, sess, true)} />
      </Collapsible>
    </div>
  );

  const evolutionBadge =
    evolutionSummary.pending_candidates + evolutionSummary.frontier_variants;

  const unreadInbox =
    postfach.filter((x) => !x.read).length +
    proposals.filter((p) => p.status === "pending").length +
    pairingCodes.length;

  const themeIdx = THEME_MODES.findIndex((t) => t.id === theme);
  const themeLabel = THEME_MODES[themeIdx]?.label ?? theme;
  const nextThemeLabel = THEME_MODES[(themeIdx + 1) % THEME_MODES.length]?.label ?? "";
  const ThemeIcon = theme === "light" ? Moon : theme === "dark" ? Sun : Monitor;

  return (
    <div data-stagger className="safe-top safe-bottom flex h-full min-h-0 flex-col text-sidebar-foreground select-none">
      {/* Brand + create */}
      <div className="flex h-12 shrink-0 items-center gap-1 pl-3 pr-2">
        <button
          type="button"
          onClick={() => setActiveView("chat")}
          className="mr-auto flex min-w-0 items-center gap-2 rounded-md py-1 text-left cursor-pointer"
        >
          <HespaMark className="h-[22px] w-[22px] shrink-0 text-foreground" />
          <span className="text-sm font-semibold tracking-[-0.01em] text-foreground">Hespa</span>
          {hostName && (
            <span className="min-w-0 truncate text-xs text-subtle-foreground" translate="no">
              {hostName}
            </span>
          )}
        </button>

        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <button
              type="button"
              data-tip="Create"
              aria-label="Create new"
              className="hespa-press inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-md border border-border bg-background text-foreground shadow-xs hover:bg-accent cursor-pointer lg:h-7 lg:w-7"
            >
              <Plus className="h-4 w-4" />
            </button>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content align="end" sideOffset={6} collisionPadding={8} className={MENU_CONTENT}>
              <DropdownMenu.Item onSelect={() => openThreadModal("thread", false)} className={MENU_ITEM}>
                <Pencil />
                New thread
              </DropdownMenu.Item>
              <DropdownMenu.Item onSelect={() => openThreadModal("thread", true)} className={MENU_ITEM}>
                <GitBranch />
                New worktree thread
              </DropdownMenu.Item>
              <DropdownMenu.Item onSelect={() => setCreateBotOpen(true)} className={MENU_ITEM}>
                <Plus />
                New bot
              </DropdownMenu.Item>
              <DropdownMenu.Separator className={MENU_SEPARATOR} />
              <DropdownMenu.Item onSelect={() => setCreateRoomOpen(true)} className={MENU_ITEM}>
                <Users />
                New room
              </DropdownMenu.Item>
              <DropdownMenu.Item onSelect={() => setAddHostOpen(true)} className={MENU_ITEM}>
                <Server />
                Add remote host
              </DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
        {controls}
      </div>

      {/* Search / command palette */}
      <div className="shrink-0 px-2 pb-2">
        <button
          type="button"
          onClick={() => setPaletteOpen(true)}
          className="hespa-press flex h-10 w-full items-center gap-2 rounded-md border border-border bg-background px-2.5 text-sm text-subtle-foreground shadow-xs hover:border-border-strong hover:text-muted-foreground cursor-pointer lg:h-8"
        >
          <Search aria-hidden className="h-4 w-4 shrink-0" />
          <span className="flex-1 truncate text-left">Search or jump to…</span>
          <kbd className="hidden shrink-0 items-center gap-0.5 rounded-[4px] border border-border px-1 text-2xs text-subtle-foreground lg:inline-flex">
            {mac ? "⌘" : "Ctrl"} K
          </kbd>
        </button>
      </div>

      {/* Everything you can open. One landmark so every destination is in one list. */}
      <nav
        ref={navRef}
        aria-label="Workspace views"
        className="relative isolate min-h-0 flex-1 overflow-y-auto overscroll-contain px-2 pb-3"
      >
        <Glide containerRef={navRef} mode="hover" className={GLIDE_HOVER} />
        <Glide containerRef={navRef} mode="active" className={GLIDE_ACTIVE} />
        <div className="space-y-px">
          <NavItem
            icon={Inbox}
            label="Inbox"
            active={inboxOpen}
            onClick={() => setInboxOpen(true)}
            title="Inbox: digests, pairing requests and proposals"
            trailing={unreadInbox > 0 ? <NavCount value={unreadInbox} tone="signal" /> : null}
            countLabel={unreadInbox > 0 ? `${unreadInbox} unread` : undefined}
          />
          <CockpitNav />
          <NavItem
            icon={Kanban}
            label="Kanban"
            active={activeView === "kanban"}
            onClick={() => setActiveView("kanban")}
            trailing={kanbanOpenCount > 0 ? <NavCount value={kanbanOpenCount} /> : null}
            countLabel={kanbanOpenCount > 0 ? `${kanbanOpenCount} open` : undefined}
          />
        </div>

        {/* Bots and their threads */}
        <SectionHeader
          actions={
            <button
              type="button"
              onClick={() => setCreateBotOpen(true)}
              data-tip="New bot"
              aria-label="New bot"
              className={HEADER_ICON_BTN}
            >
              <Plus className="h-3.5 w-3.5" />
            </button>
          }
        >
          Bots
        </SectionHeader>
        {bots.length === 0 ? (
          <button
            type="button"
            onClick={() => setCreateBotOpen(true)}
            className="flex w-full items-center gap-2 rounded-md border border-dashed border-border-strong px-2.5 py-2 text-left text-xs text-muted-foreground hover:bg-sidebar-accent hover:text-foreground cursor-pointer"
          >
            <Plus className="h-3.5 w-3.5 shrink-0" />
            Create your first bot
          </button>
        ) : (
          <div className="space-y-1.5">
            {bots.map((bot) => {
              const sessions = sessionsByBot[bot.id] || [];
              const sandbox = botSandboxes[bot.id];
              const isSandboxed = Boolean(sandbox && sandbox.mode !== "off");
              const sorted = sortSessions(sessions);
              const regularActive: Session[] = [];
              const kanbanActive: Session[] = [];
              const archived: Session[] = [];
              for (const s of sorted) {
                if (s.kind === "main") regularActive.push(s);
                else if (s.archived) archived.push(s);
                else if (isKanbanSessionTitle(s.title)) kanbanActive.push(s);
                else regularActive.push(s);
              }
              const busy = sessions.some((s) => s.status === "running");
              const waiting = sessions.some((s) => s.status === "waiting_permission");
              const kanbanUnread = kanbanActive.reduce((acc, s) => acc + (s.unread_count || 0), 0);
              const kanbanRunning = kanbanActive.some(
                (s) => s.status === "running" || s.status === "waiting_permission"
              );
              return (
                <div key={bot.id}>
                  <div className="group flex min-h-10 items-center gap-2 rounded-md pl-1 pr-1 lg:min-h-8">
                    <BotAvatar
                      name={bot.name}
                      status={waiting ? "waiting" : busy ? "running" : null}
                      className="h-[22px] w-[22px] rounded-[6px]"
                    />
                    <span className="min-w-0 truncate text-sm font-medium text-foreground" translate="no">
                      {bot.name}
                    </span>
                    {isSandboxed && sandbox && (
                      <span
                        title={`Sandboxed (${sandbox.mode}${sandbox.image ? ` · ${sandbox.image}` : ""}${sandbox.network_none ? " · --network none" : ""})`}
                        className="inline-flex shrink-0 items-center text-subtle-foreground"
                      >
                        <Box className="h-3 w-3" />
                        <span className="sr-only">Sandboxed: {sandbox.mode}</span>
                      </span>
                    )}
                    <span className="ml-auto shrink-0 text-2xs text-subtle-foreground lg:group-focus-within:hidden lg:group-hover:hidden">
                      {botEngineTag(bot)}
                    </span>
                    <DropdownMenu.Root>
                      <DropdownMenu.Trigger asChild>
                        <button
                          type="button"
                          data-tip={`Actions for ${bot.name}`}
                          aria-label={`Actions for bot ${bot.name}`}
                          className={cn(
                            HEADER_ICON_BTN,
                            "lg:ml-auto lg:hidden lg:group-focus-within:inline-flex lg:group-hover:inline-flex lg:data-[state=open]:inline-flex"
                          )}
                        >
                          <MoreHorizontal className="h-3.5 w-3.5" />
                        </button>
                      </DropdownMenu.Trigger>
                      <DropdownMenu.Portal>
                        <DropdownMenu.Content align="end" sideOffset={6} collisionPadding={8} className={MENU_CONTENT}>
                          <DropdownMenu.Label className={MENU_LABEL}>{bot.name}</DropdownMenu.Label>
                          <DropdownMenu.Item onSelect={() => setEditingBot(bot)} className={MENU_ITEM}>
                            <Settings2 />
                            Edit bot
                          </DropdownMenu.Item>
                          <DropdownMenu.Separator className={MENU_SEPARATOR} />
                          <DropdownMenu.Item
                            onSelect={() =>
                              confirmAction({
                                title: `Delete Bot "${bot.name}"`,
                                description: `Delete bot "${bot.name}" and all of its stored sessions? Files in "${bot.workspace_path}" on disk will not be removed.`,
                                confirmLabel: "Delete Bot",
                                destructive: true,
                                onConfirm: () => deleteBot(bot.id),
                              })
                            }
                            className={MENU_ITEM_DANGER}
                          >
                            <Trash2 />
                            Delete bot
                          </DropdownMenu.Item>
                        </DropdownMenu.Content>
                      </DropdownMenu.Portal>
                    </DropdownMenu.Root>
                  </div>
                  <div className="space-y-px">
                    <ExitRows items={regularActive} getKey={sessionKey} render={(sess) => renderSessionRow(bot.id, sess, false)} />
                    {kanbanActive.length > 0 &&
                      renderGroup(
                        "Kanban",
                        kanbanActive,
                        Boolean(expandedKanban[bot.id]),
                        () => setExpandedKanban((prev) => ({ ...prev, [bot.id]: !prev[bot.id] })),
                        bot.id,
                        <span className="ml-auto flex shrink-0 items-center gap-1">
                          {kanbanRunning && <Loader2 className="h-3 w-3 animate-spin text-signal" />}
                          {kanbanUnread > 0 && (
                            <span className="inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-signal-soft px-1.5 text-2xs font-semibold text-signal tabular-nums">
                              {kanbanUnread}
                            </span>
                          )}
                        </span>
                      )}
                    {archived.length > 0 &&
                      renderGroup(
                        "Archive",
                        archived,
                        Boolean(expandedArchive[bot.id]),
                        () => setExpandedArchive((prev) => ({ ...prev, [bot.id]: !prev[bot.id] })),
                        bot.id
                      )}
                  </div>
                </div>
              );
            })}
          </div>
        )}

        {/* War-Rooms (only once there is one; create from the + menu) */}
        {rooms.length > 0 && (
          <>
            <SectionHeader
              actions={
                <button
                  type="button"
                  onClick={() => setCreateRoomOpen(true)}
                  data-tip="New room"
                  aria-label="New room"
                  className={HEADER_ICON_BTN}
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              }
            >
              Rooms
              <ExperimentalTag />
            </SectionHeader>
            <div className="space-y-px">
              {rooms.map((r) => {
                const isActive = activeView === "chat" && activeRoomId === r.id;
                return (
                  <button
                    key={r.id}
                    type="button"
                    onClick={() => selectRoom(r.id)}
                    data-glide=""
                    data-active={isActive || undefined}
                    className={cn(ROW, isActive ? ROW_ACTIVE : ROW_IDLE)}
                  >
                    <Hash aria-hidden className="h-4 w-4 shrink-0 text-subtle-foreground" />
                    <span className="truncate">{r.name}</span>
                    <span className="ml-auto text-2xs text-subtle-foreground tabular-nums" title="Bots in this room">
                      {r.bot_ids.length}
                    </span>
                  </button>
                );
              })}
            </div>
          </>
        )}

        {/* Remote hosts (only once one is added) */}
        {remoteHosts.length > 0 && (
          <>
            <SectionHeader
              actions={
                <>
                  <button
                    type="button"
                    onClick={() => sendFrame({ type: "list_remote_bots" })}
                    data-tip="Refresh remote hosts"
                    aria-label="Refresh remote hosts"
                    className={HEADER_ICON_BTN}
                  >
                    <RefreshCw className="h-3 w-3" />
                  </button>
                  <button
                    type="button"
                    onClick={() => setAddHostOpen(true)}
                    data-tip="Add remote host"
                    aria-label="Add remote host"
                    className={HEADER_ICON_BTN}
                  >
                    <Plus className="h-3.5 w-3.5" />
                  </button>
                </>
              }
            >
              Remote hosts
            </SectionHeader>
            <div className="space-y-1.5">
              {remoteHosts.map((rh) => {
                const hName = rh.host.name || rh.host.tailscale_name || "peer";
                return (
                  <div key={rh.host.id}>
                    <div className="group flex min-h-10 items-center gap-2 rounded-md pl-1 pr-1 text-sm lg:min-h-8">
                      <span className="relative grid h-5 w-5 shrink-0 place-items-center rounded-[5px] border border-border bg-background text-muted-foreground">
                        <Server aria-hidden className="h-3 w-3" />
                        <span
                          title={rh.connected ? "Connected" : rh.error ? `Offline: ${rh.error}` : "Offline"}
                          className={cn(
                            "absolute -right-0.5 -bottom-0.5 h-2 w-2 rounded-full ring-2 ring-sidebar",
                            rh.connected ? "bg-success" : "bg-subtle-foreground"
                          )}
                        />
                      </span>
                      <span className="min-w-0 truncate font-medium text-foreground" translate="no">
                        {hName}
                      </span>
                      <span className="sr-only">
                        {rh.connected ? "connected" : rh.error ? `offline: ${rh.error}` : "offline"}
                      </span>
                      <div className="ml-auto flex shrink-0 items-center gap-px">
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
                            HEADER_ICON_BTN,
                            hostAuthByHost[rh.host.id]
                              ? "text-muted-foreground"
                              : "lg:opacity-0 lg:group-hover:opacity-100 lg:focus:opacity-100"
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
                          data-tip={`Remove remote host ${hName}`}
                          aria-label={`Remove remote host ${hName}`}
                          className={cn(
                            HEADER_ICON_BTN,
                            "hover:bg-danger-soft hover:text-destructive lg:opacity-0 lg:group-hover:opacity-100 lg:focus:opacity-100"
                          )}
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
                        <div key={rb.id} className="space-y-px">
                          <button
                            type="button"
                            onClick={() => selectRemoteBot(hName, rb.id, rb.name)}
                            data-glide=""
                            data-active={(isBotActive && !activeRemote?.sessionId) || undefined}
                            className={cn(
                              ROW,
                              "pl-7",
                              isBotActive && !activeRemote?.sessionId
                                ? ROW_ACTIVE
                                : isBotActive
                                  ? "font-medium text-foreground"
                                  : ROW_IDLE
                            )}
                          >
                            <span className="truncate" translate="no">
                              {rb.name}
                            </span>
                            <span className="ml-auto text-2xs text-subtle-foreground">{botEngineTag(rb)}</span>
                          </button>
                          {isBotActive && rSessions.length > 0 && (
                            <div className="space-y-px">
                              {rSessions.map((rs) => {
                                const isSessActive = activeRemote?.sessionId === rs.id;
                                const label = rs.title || (rs.kind === "main" ? "Main" : "Thread");
                                return (
                                  <button
                                    key={rs.id}
                                    type="button"
                                    onClick={() => selectRemoteBot(hName, rb.id, rb.name, rs.id, label)}
                                    data-glide=""
                                    data-active={isSessActive || undefined}
                                    className={cn(ROW, "pl-9", isSessActive ? ROW_ACTIVE : ROW_IDLE)}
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
          </>
        )}

        {/* Everything else in the workspace */}
        <div className="pt-2">
          <button
            type="button"
            onClick={toggleWorkspace}
            aria-expanded={workspaceOpen}
            className="flex h-8 w-full items-center gap-1 rounded-md pl-2 pr-1 text-left text-2xs font-medium text-subtle-foreground hover:text-muted-foreground cursor-pointer"
          >
            Workspace
            <ChevronRight
              aria-hidden
              className={cn("h-3 w-3 transition-transform duration-150", workspaceOpen && "rotate-90")}
            />
          </button>
          <Collapsible open={workspaceOpen} innerClassName="space-y-px">
            <>
              {WORKSPACE_NAV.map((item) => (
                <NavItem
                  key={item.id}
                  icon={item.icon}
                  label={item.label}
                  active={activeView === item.id}
                  onClick={() => setActiveView(item.id)}
                  trailing={
                    item.experimental ? (
                      <span className="ml-auto">
                        <ExperimentalTag />
                      </span>
                    ) : null
                  }
                />
              ))}
              <NavItem
                icon={Dna}
                label="Evolution"
                active={evolutionOpen}
                onClick={() => setEvolutionOpen(true)}
                title={
                  evolutionBadge > 0
                    ? `Evolution (${evolutionSummary.pending_candidates} pending · ${evolutionSummary.frontier_variants} frontier)`
                    : "Hespa Evolution (Skills & Code Archive)"
                }
                trailing={
                  <span className="ml-auto flex items-center gap-1.5">
                    {evolutionBadge > 0 && <NavCount value={evolutionBadge} />}
                    <ExperimentalTag />
                  </span>
                }
                countLabel={evolutionBadge > 0 ? `${evolutionBadge} to review` : undefined}
              />
            </>
          </Collapsible>
        </div>
      </nav>

      {/* Footer: preferences + version */}
      <div className="flex h-12 shrink-0 items-center gap-0.5 border-t border-sidebar-border px-2 lg:h-11">
        <button
          type="button"
          onClick={toggleTheme}
          data-tip={`Theme: ${themeLabel}. Switch to ${nextThemeLabel}`}
          aria-label={`Theme: ${themeLabel}. Switch to ${nextThemeLabel}`}
          className={FOOTER_ICON_BTN}
        >
          <ThemeIcon className="h-4 w-4" />
        </button>
        <button
          type="button"
          onClick={() => remote.setDevicesOpen(true)}
          data-tip="Devices & notifications"
          aria-label="Devices & notifications"
          className={FOOTER_ICON_BTN}
        >
          <Smartphone className="h-4 w-4" />
        </button>
        <button
          type="button"
          onClick={() => setShortcutsOpen(true)}
          data-tip="Keyboard shortcuts"
          aria-label="Keyboard shortcuts"
          className={cn(FOOTER_ICON_BTN, "hidden lg:inline-flex")}
        >
          <Keyboard className="h-4 w-4" />
        </button>
        <div className="ml-auto min-w-0">
          <UpdateFooter />
        </div>
      </div>
    </div>
  );
}
