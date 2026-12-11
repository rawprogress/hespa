import { ConfigIssuesIndicator } from "@/components/ConfigIssuesDialog";
import * as DropdownMenu from "@radix-ui/react-dropdown-menu";
import { HespaMark } from "@/components/HespaMark";
import {
  BarChart3,
  Box,
  CircleArrowUp,
  Smartphone,
  FileDiff,
  GitBranch,
  GitFork,
  GitMerge,
  Gauge,
  Hash,
  History,
  Inbox,
  Menu,
  MoreHorizontal,
  RadioTower,
  Repeat,
  Search,
  Target,
  Trash2,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { UpdateIndicator } from "@/components/UpdateUI";
import { channelSummary } from "@/lib/channels";
import { compactTokenCount, contextPercent } from "@/lib/format";
import { engineUtilization } from "@/lib/quota";
import { useHespa } from "@/lib/store";
import type { ActiveView } from "@/lib/types";
import { cn } from "@/lib/utils";
import { MENU_CONTENT, MENU_ITEM, MENU_ITEM_DANGER, MENU_LABEL, MENU_SEPARATOR } from "@/components/ui/menu";

const VIEW_TITLES: Record<ActiveView, string> = {
  chat: "Chat",
  kanban: "Kanban",
  playbooks: "Playbooks",
  memory: "Memory",
  jobs: "Routines",
  hooks: "Hooks",
  library: "Library",
  knowledge: "Docs",
  audit: "Audit",
  quota: "Quota",
  needs_you: "Needs you",
  mission_control: "Mission Control",
};

/** One-line description next to a view title (desktop only). */
const VIEW_HINTS: Partial<Record<ActiveView, string>> = {
  kanban: "Tasks your bots pick up and ship",
  playbooks: "Multi-media handbooks bots can follow",
  memory: "Facts your bots remember",
  jobs: "Scheduled and triggered work",
  hooks: "Event hooks and webhooks",
  library: "Skills, MCP servers and prompts",
  knowledge: "Shared knowledge docs",
  audit: "Everything bots did, live",
  quota: "Usage windows and spend per engine",
  needs_you: "Permissions, questions and reviews waiting on you",
  mission_control: "Everything running right now",
};

export function Topbar() {
  const {
    connected,
    activeView,
    setActiveView,
    setMobileSidebarOpen,
    setPaletteOpen,
    setInboxOpen,
    setSearchOpen,
    setGoalModalOpen,
    setLoopModalOpen,
    bots,
    sessionsByBot,
    activeBotId,
    activeSessionId,
    activeRoomId,
    rooms,
    activeRemote,
    remoteSessionsByBot,
    selectRemoteBot,
    sessionModel,
    rateLimit,
    quotaStats,
    postfach,
    proposals,
    pairingCodes,
    botSandboxes,
    sendFrame,
    openRewindModal,
    openThreadModal,
    openDiffReview,
    confirmAction,
    setUpdatesOpen,
    remote,
    channelStatuses,
    setChannelsOpen,
  } = useHespa();
  const channelCounts = channelSummary(channelStatuses);
  const channelInfo = channelCounts.configured > 0 ? channelCounts : null;

  const activeBot = bots.find((b) => b.id === activeBotId) || null;
  const activeSandbox = activeBot ? botSandboxes[activeBot.id] || null : null;
  const activeSession =
    activeBot && activeSessionId
      ? (sessionsByBot[activeBot.id] || []).find((s) => s.id === activeSessionId) || null
      : null;
  const activeRoom = activeRoomId ? rooms.find((r) => r.id === activeRoomId) || null : null;

  const remoteThreads = activeRemote
    ? remoteSessionsByBot[`${activeRemote.hostName}:${activeRemote.botId}`] || []
    : [];

  const unreadInbox =
    postfach.filter((x) => !x.read).length +
    proposals.filter((p) => p.status === "pending").length +
    pairingCodes.length;

  // The active bot's engine limits first, then the last limit any engine reported.
  let utilPct: number | null = engineUtilization(quotaStats, activeBot?.engine);
  if (utilPct == null && typeof rateLimit?.utilization === "number") {
    utilPct = rateLimit.utilization <= 1 ? rateLimit.utilization * 100 : rateLimit.utilization;
  } else if (utilPct == null && typeof quotaStats?.utilization_pct === "number") {
    utilPct = quotaStats.utilization_pct;
  }
  const ctxPct = contextPercent(activeSession?.context);
  const cost = typeof quotaStats?.total_cost_usd === "number" ? quotaStats.total_cost_usd : null;
  const quotaParts: string[] = [];
  if (utilPct != null) quotaParts.push(`${Math.round(utilPct)}%`);
  if (cost != null && cost > 0) quotaParts.push(`$${cost.toFixed(2)}`);

  const isLocalSession =
    activeView === "chat" && !activeRoom && !activeRemote && Boolean(activeSession);

  const requestDiscardWorktree = () => {
    if (!activeSession) return;
    const sid = activeSession.id;
    const label = activeSession.title || "this worktree";
    confirmAction({
      title: "Discard Worktree",
      description: `Permanently discard all uncommitted changes and delete the Git worktree for "${label}"?`,
      confirmLabel: "Discard Worktree",
      destructive: true,
      onConfirm: () => {
        sendFrame({
          type: "worktree_action",
          session_id: sid,
          action: "discard",
        });
      },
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
      onConfirm: () => {
        sendFrame({ type: "delete_room", room_id: rid });
      },
    });
  };

  const ICON_BTN = "min-h-10 min-w-10 lg:min-h-0 lg:min-w-0";

  return (
    <header className="safe-top flex min-h-12 shrink-0 items-center justify-between gap-2 border-b border-border bg-background pl-[max(0.5rem,env(safe-area-inset-left))] pr-[max(0.5rem,env(safe-area-inset-right))] sm:px-4">
      {/* Left: navigation toggle + where you are */}
      <div className="flex min-w-0 items-center gap-1 sm:gap-2">
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setMobileSidebarOpen(true)}
          aria-label="Open navigation"
          className={cn(ICON_BTN, "lg:hidden")}
        >
          <Menu className="h-[18px] w-[18px]" />
        </Button>

        {activeView !== "chat" ? (
          <div className="flex min-w-0 items-baseline gap-3">
            <h1 className="truncate text-sm font-semibold text-foreground">{VIEW_TITLES[activeView]}</h1>
            {VIEW_HINTS[activeView] && (
              <span className="hidden truncate text-xs text-subtle-foreground xl:inline">
                {VIEW_HINTS[activeView]}
              </span>
            )}
          </div>
        ) : activeRoom ? (
          <div className="flex min-w-0 items-center gap-2">
            <span className="flex min-w-0 items-center gap-1 text-sm font-semibold text-foreground">
              <Hash aria-hidden className="h-4 w-4 shrink-0 text-subtle-foreground" />
              <span className="truncate">{activeRoom.name}</span>
            </span>
            <div className="hidden items-center gap-1 sm:flex">
              {activeRoom.bot_ids.map((bid) => {
                const name = bots.find((b) => b.id === bid)?.name || "bot";
                return (
                  <Badge key={bid} variant="secondary">
                    @{name}
                  </Badge>
                );
              })}
            </div>
          </div>
        ) : activeRemote ? (
          <div className="flex min-w-0 items-center gap-1.5 text-sm sm:gap-2">
            <Badge variant="info">{activeRemote.hostName}</Badge>
            <span className="truncate font-semibold text-foreground">{activeRemote.botName}</span>
            {remoteThreads.length > 0 ? (
              <>
                <span aria-hidden className="text-subtle-foreground">/</span>
                <select
                  aria-label="Remote thread"
                  value={activeRemote.sessionId || ""}
                  onChange={(e) => {
                    const chosen = remoteThreads.find((s) => s.id === e.target.value);
                    if (chosen) {
                      selectRemoteBot(
                        activeRemote.hostName,
                        activeRemote.botId,
                        activeRemote.botName,
                        chosen.id,
                        chosen.title || (chosen.kind === "main" ? "Main" : "Thread")
                      );
                    }
                  }}
                  className="h-7 max-w-[160px] truncate rounded-md border border-border bg-background px-2 text-xs text-foreground cursor-pointer"
                >
                  {remoteThreads.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.title || (s.kind === "main" ? "Main" : "Thread")}
                    </option>
                  ))}
                </select>
              </>
            ) : activeRemote.sessionTitle ? (
              <>
                <span aria-hidden className="text-subtle-foreground">/</span>
                <span className="truncate text-muted-foreground">{activeRemote.sessionTitle}</span>
              </>
            ) : null}
          </div>
        ) : activeBot && activeSession ? (
          <div className="flex min-w-0 items-center gap-1.5 text-sm">
            <span className="hidden shrink-0 truncate text-muted-foreground sm:inline" translate="no">
              {activeBot.name}
            </span>
            <span aria-hidden className="hidden text-subtle-foreground sm:inline">/</span>
            <span className="truncate font-semibold text-foreground">
              <span className="sm:hidden" translate="no">{activeBot.name} · </span>
              {activeSession.title || (activeSession.kind === "main" ? "Main" : "Thread")}
            </span>
            {activeSession.worktree_path && (
              <Badge variant="info" title={activeSession.worktree_path} className="ml-1 hidden sm:inline-flex">
                <GitBranch className="h-3 w-3" />
                Worktree
              </Badge>
            )}
            {activeSandbox && activeSandbox.mode !== "off" && (
              <Badge
                variant="secondary"
                title={`Container sandbox: ${activeSandbox.mode}${activeSandbox.image ? ` (${activeSandbox.image})` : ""}${activeSandbox.network_none ? " · --network none" : ""}`}
                className="ml-1 hidden sm:inline-flex"
              >
                <Box className="h-3 w-3" />
                {activeSandbox.mode}
                {activeSandbox.network_none ? " · net off" : ""}
              </Badge>
            )}
          </div>
        ) : (
          <span className="flex items-center gap-2 text-sm font-semibold text-foreground">
            <HespaMark className="h-5 w-5 lg:hidden" />
            Hespa
          </span>
        )}
      </div>

      {/* Right: session meters + actions */}
      <div className="flex shrink-0 items-center gap-0.5 sm:gap-1">
        {activeView === "chat" && sessionModel && (
          <span
            title="Model of this session"
            className="mr-1 hidden max-w-[180px] truncate text-xs text-subtle-foreground xl:inline"
            translate="no"
          >
            {sessionModel}
          </span>
        )}

        {activeView === "chat" && ctxPct != null && activeSession?.context && (
          <span
            title={`Context window: ${compactTokenCount(activeSession.context.used_tokens)} of ${compactTokenCount(activeSession.context.window_tokens)} tokens used`}
            aria-label={`Context window ${ctxPct}% used`}
            role="img"
            className={cn(
              "mr-1 hidden items-center gap-1.5 text-xs tabular-nums md:inline-flex",
              ctxPct >= 85 ? "text-destructive" : ctxPct >= 60 ? "text-warning" : "text-subtle-foreground"
            )}
          >
            <MeterRing pct={ctxPct} />
            {ctxPct}%
          </span>
        )}

        {quotaParts.length > 0 && (
          <button
            type="button"
            onClick={() => setActiveView("quota")}
            title="Open Quota & Spend"
            className={cn(
              "mr-1 hidden h-7 items-center gap-1.5 rounded-md px-2 text-xs tabular-nums transition-colors cursor-pointer hover:bg-accent md:inline-flex",
              utilPct != null && utilPct >= 90
                ? "text-destructive"
                : utilPct != null && utilPct >= 75
                  ? "text-warning"
                  : "text-subtle-foreground hover:text-foreground"
            )}
          >
            <Gauge aria-hidden className="h-3.5 w-3.5" />
            {quotaParts.join(" · ")}
          </button>
        )}

        {isLocalSession && activeSession?.worktree_path && (
          <div className="mr-1 hidden items-center rounded-md border border-border p-0.5 md:inline-flex">
            <Button variant="ghost" size="xs" onClick={() => openDiffReview(activeSession.id)}>
              <FileDiff className="h-3.5 w-3.5" />
              Review diff
            </Button>
            <Button
              variant="ghost"
              size="xs"
              onClick={() =>
                sendFrame({
                  type: "worktree_action",
                  session_id: activeSession.id,
                  action: "rebase_merge",
                })
              }
            >
              <GitMerge className="h-3.5 w-3.5" />
              Rebase & merge
            </Button>
            <Button variant="ghost" size="xs" className="hover:text-destructive" onClick={requestDiscardWorktree}>
              Discard
            </Button>
          </div>
        )}

        {isLocalSession && (
          <>
            <Button
              variant="ghost"
              size="sm"
              onClick={openRewindModal}
              title="Checkpoints & Rewind"
              className="hidden md:inline-flex"
            >
              <History className="h-3.5 w-3.5" />
              Rewind
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => openThreadModal("fork", false)}
              title="Fork active session"
              className="hidden md:inline-flex"
            >
              <GitFork className="h-3.5 w-3.5" />
              Fork
            </Button>
          </>
        )}

        {activeView === "chat" && activeRoom && (
          <Button
            variant="ghost"
            size="sm"
            className={cn(ICON_BTN, "hover:text-destructive")}
            onClick={requestDeleteRoom}
            title="Delete War-Room"
          >
            <Trash2 className="h-3.5 w-3.5" />
            <span className="hidden sm:inline">Delete</span>
          </Button>
        )}

        <Button
          variant="ghost"
          size="icon"
          onClick={() => setSearchOpen(true)}
          title="Search transcript history (/search)"
          aria-label="Search transcript history"
          className="hidden md:inline-flex"
        >
          <Search className="h-4 w-4" />
        </Button>

        <ConfigIssuesIndicator />
        <UpdateIndicator />

        {!connected && (
          <span
            role="status"
            title="Reconnecting to the Hespa daemon"
            className="inline-flex h-7 items-center gap-1.5 rounded-full bg-warning-soft px-2.5 text-xs font-medium text-warning"
          >
            <span className="hespa-live-dot h-1.5 w-1.5 rounded-full bg-current" />
            <span className="hidden sm:inline">Connecting…</span>
          </span>
        )}

        {/* Mobile overflow menu (worktree, rewind, fork, goal, loop, search, quota, settings) */}
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <Button variant="ghost" size="icon" aria-label="Session actions" className={cn(ICON_BTN, "md:hidden")}>
              <MoreHorizontal className="h-[18px] w-[18px]" />
            </Button>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content align="end" sideOffset={6} collisionPadding={8} className={cn(MENU_CONTENT, "min-w-[232px]")}>
              {isLocalSession && activeSession?.worktree_path && (
                <>
                  <DropdownMenu.Label className={MENU_LABEL}>Worktree</DropdownMenu.Label>
                  <DropdownMenu.Item onSelect={() => openDiffReview(activeSession.id)} className={MENU_ITEM}>
                    <FileDiff />
                    Review Diff & PR
                  </DropdownMenu.Item>
                  <DropdownMenu.Item
                    onSelect={() =>
                      sendFrame({
                        type: "worktree_action",
                        session_id: activeSession.id,
                        action: "rebase_merge",
                      })
                    }
                    className={MENU_ITEM}
                  >
                    <GitMerge />
                    Rebase & Merge
                  </DropdownMenu.Item>
                  <DropdownMenu.Item onSelect={requestDiscardWorktree} className={MENU_ITEM_DANGER}>
                    <Trash2 />
                    Discard Worktree
                  </DropdownMenu.Item>
                  <DropdownMenu.Separator className={MENU_SEPARATOR} />
                </>
              )}

              {isLocalSession && (
                <>
                  <DropdownMenu.Item onSelect={openRewindModal} className={MENU_ITEM}>
                    <History />
                    Checkpoints & Rewind
                  </DropdownMenu.Item>
                  <DropdownMenu.Item onSelect={() => openThreadModal("fork", false)} className={MENU_ITEM}>
                    <GitFork />
                    Fork Session
                  </DropdownMenu.Item>
                  <DropdownMenu.Item onSelect={() => setGoalModalOpen(true)} className={MENU_ITEM}>
                    <Target />
                    Configure /goal
                  </DropdownMenu.Item>
                  <DropdownMenu.Item onSelect={() => setLoopModalOpen(true)} className={MENU_ITEM}>
                    <Repeat />
                    Configure /loop
                  </DropdownMenu.Item>
                  <DropdownMenu.Separator className={MENU_SEPARATOR} />
                </>
              )}

              <DropdownMenu.Item onSelect={() => setSearchOpen(true)} className={MENU_ITEM}>
                <Search />
                Search Transcripts
              </DropdownMenu.Item>
              <DropdownMenu.Item onSelect={() => setActiveView("quota")} className={MENU_ITEM}>
                <BarChart3 />
                <span className="flex-1">Quota & Spend</span>
                {quotaParts.length > 0 && (
                  <span className="text-xs text-muted-foreground tabular-nums">{quotaParts.join(" · ")}</span>
                )}
              </DropdownMenu.Item>
              <DropdownMenu.Item onSelect={() => remote.setDevicesOpen(true)} className={MENU_ITEM}>
                <Smartphone />
                Devices &amp; Notifications
              </DropdownMenu.Item>
              <DropdownMenu.Item onSelect={() => setChannelsOpen(true)} className={MENU_ITEM}>
                <RadioTower />
                <span className="flex-1">Channels</span>
                {channelInfo && (
                  <span
                    className={cn(
                      "text-xs tabular-nums",
                      channelInfo.attention > 0 ? "text-destructive" : "text-muted-foreground"
                    )}
                  >
                    {channelInfo.connected}/{channelInfo.configured}
                  </span>
                )}
              </DropdownMenu.Item>
              <DropdownMenu.Item onSelect={() => setUpdatesOpen(true)} className={MENU_ITEM}>
                <CircleArrowUp />
                Updates
              </DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>

        {/* Mobile: palette + inbox within reach of the header */}
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setPaletteOpen(true)}
          aria-label="Command palette"
          className={cn(ICON_BTN, "lg:hidden")}
        >
          <Search className="h-[18px] w-[18px]" />
        </Button>
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setInboxOpen(true)}
          aria-label="Inbox"
          className={cn(ICON_BTN, "relative lg:hidden")}
        >
          <Inbox className="h-[18px] w-[18px]" />
          {unreadInbox > 0 && (
            <span className="absolute right-1.5 top-1.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-signal px-1 text-[10px] font-semibold text-signal-foreground tabular-nums">
              {unreadInbox}
            </span>
          )}
        </Button>
      </div>
    </header>
  );
}

/** Tiny circular meter (context window fill). */
function MeterRing({ pct }: { pct: number }) {
  const r = 5.5;
  const c = 2 * Math.PI * r;
  const filled = Math.max(0, Math.min(100, pct)) / 100;
  return (
    <svg aria-hidden viewBox="0 0 14 14" className="h-3.5 w-3.5 -rotate-90">
      <circle cx="7" cy="7" r={r} fill="none" stroke="currentColor" strokeOpacity="0.2" strokeWidth="2" />
      <circle
        cx="7"
        cy="7"
        r={r}
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeDasharray={`${(c * filled).toFixed(2)} ${c.toFixed(2)}`}
      />
    </svg>
  );
}
