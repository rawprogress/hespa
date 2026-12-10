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
  History,
  Inbox,
  Menu,
  MessageSquare,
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

const VIEW_TITLES: Record<ActiveView, string> = {
  chat: "Chat",
  kanban: "Kanban Board",
  playbooks: "AI Playbooks",
  memory: "Cognitive Memory",
  jobs: "Routines & Jobs",
  hooks: "Event Hooks & Webhooks",
  library: "Skills & MCP Library",
  knowledge: "Shared Knowledge Docs",
  audit: "Live Audit Trail",
  quota: "Quota & Spend",
  needs_you: "Needs You",
  mission_control: "Mission Control",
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

  return (
    <header className="safe-top flex min-h-12 shrink-0 items-center justify-between gap-2 border-b border-border bg-background/95 pl-[max(0.625rem,env(safe-area-inset-left))] pr-[max(0.625rem,env(safe-area-inset-right))] backdrop-blur-xs sm:px-3">
      {/* Left: Hamburger + Breadcrumb */}
      <div className="flex min-w-0 items-center gap-1.5 sm:gap-2">
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setMobileSidebarOpen(true)}
          aria-label="Open navigation"
          className="min-h-10 min-w-10 lg:hidden"
        >
          <Menu className="h-4 w-4" />
        </Button>

        {activeView !== "chat" ? (
          <div className="flex min-w-0 items-center gap-2">
            <Button
              variant="ghost"
              size="xs"
              onClick={() => setActiveView("chat")}
              className="text-muted-foreground hover:text-foreground"
            >
              <MessageSquare className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">Chat</span>
            </Button>
            <span className="text-muted-foreground/50">/</span>
            <h1 className="truncate text-[13.5px] font-semibold tracking-tight text-foreground">
              {VIEW_TITLES[activeView]}
            </h1>
          </div>
        ) : activeRoom ? (
          <div className="flex min-w-0 items-center gap-2">
            <span className="truncate text-[13.5px] font-semibold text-foreground">
              # {activeRoom.name}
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
          <div className="flex min-w-0 items-center gap-1.5 sm:gap-2">
            <Badge variant="info">{activeRemote.hostName}</Badge>
            <span className="truncate text-[13.5px] font-semibold text-foreground">
              {activeRemote.botName}
            </span>
            {remoteThreads.length > 0 ? (
              <>
                <span className="text-muted-foreground/50">/</span>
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
                  className="h-7 max-w-[160px] truncate rounded-md border border-border bg-secondary px-2 text-xs text-foreground focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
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
                <span className="text-muted-foreground/50">/</span>
                <span className="truncate text-[13px] text-muted-foreground">
                  {activeRemote.sessionTitle}
                </span>
              </>
            ) : null}
          </div>
        ) : activeBot && activeSession ? (
          <div className="flex min-w-0 items-center gap-1.5">
            <span className="truncate text-[13.5px] font-semibold text-foreground">
              {activeBot.name}
            </span>
            <span className="text-muted-foreground/50">/</span>
            <span className="truncate text-[13px] text-muted-foreground">
              {activeSession.title || (activeSession.kind === "main" ? "Main" : "Thread")}
            </span>
            {activeSession.worktree_path && (
              <Badge variant="info" title={activeSession.worktree_path} className="ml-1 hidden xs:inline-flex sm:inline-flex">
                <GitBranch className="h-3 w-3" />
                worktree
              </Badge>
            )}
            {activeSandbox && activeSandbox.mode !== "off" && (
              <Badge
                variant="secondary"
                title={`Container sandbox: ${activeSandbox.mode}${activeSandbox.image ? ` (${activeSandbox.image})` : ""}${activeSandbox.network_none ? " · --network none" : ""}`}
                className="ml-1 border-border bg-secondary text-foreground"
              >
                <Box className="h-3 w-3 text-muted-foreground" />
                {activeSandbox.mode}
                {activeSandbox.network_none ? " · net:off" : ""}
              </Badge>
            )}
          </div>
        ) : (
          <span className="flex items-center gap-2 text-[13.5px] font-semibold text-foreground">
            <HespaMark className="h-5 w-5 lg:hidden" />
            Hespa
          </span>
        )}
      </div>

      {/* Right: Context Actions + Telemetry */}
      <div className="flex shrink-0 items-center gap-1 sm:gap-1.5">
        {isLocalSession && activeSession?.worktree_path && (
          <div className="hidden items-center gap-0.5 rounded-md border border-border bg-secondary/50 p-0.5 md:inline-flex">
            <Button
              variant="ghost"
              size="xs"
              onClick={() => openDiffReview(activeSession.id)}
            >
              Review Diff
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
              Rebase & Merge
            </Button>
            <Button
              variant="ghost"
              size="xs"
              className="hover:text-destructive"
              onClick={requestDiscardWorktree}
            >
              Discard
            </Button>
          </div>
        )}

        {isLocalSession && (
          <>
            <Button
              variant="ghost"
              size="xs"
              onClick={openRewindModal}
              title="Checkpoints & Rewind"
              className="hidden sm:inline-flex"
            >
              <History className="h-3.5 w-3.5" />
              Rewind
            </Button>
            <Button
              variant="ghost"
              size="xs"
              onClick={() => openThreadModal("fork", false)}
              title="Fork active session"
              className="hidden sm:inline-flex"
            >
              <GitFork className="h-3.5 w-3.5" />
              Fork
            </Button>
          </>
        )}

        {activeView === "chat" && activeRoom && (
          <Button
            variant="ghost"
            size="xs"
            className="min-h-10 min-w-10 hover:text-destructive sm:min-h-0 sm:min-w-0"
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
          title="Search Transcript History (/search)"
          aria-label="Search transcript history"
          className="hidden md:inline-flex"
        >
          <Search className="h-3.5 w-3.5" />
        </Button>

        {sessionModel && activeView === "chat" && (
          <Badge variant="outline" className="hidden px-2 py-1 text-[11px] md:inline-flex">
            {sessionModel}
          </Badge>
        )}

        {activeView === "chat" && ctxPct != null && activeSession?.context && (
          <span
            title={`Context window: ${compactTokenCount(activeSession.context.used_tokens)} of ${compactTokenCount(activeSession.context.window_tokens)} tokens used`}
            aria-label={`Context window ${ctxPct}% used`}
            className={cn(
              "hidden items-center gap-1.5 rounded-md border px-2 py-1 font-mono text-[11px] tabular-nums md:inline-flex",
              ctxPct >= 85
                ? "border-destructive/40 bg-destructive/10 text-destructive"
                : ctxPct >= 60
                  ? "border-amber-500/40 bg-amber-500/10 text-amber-500"
                  : "border-border bg-secondary/50 text-muted-foreground"
            )}
          >
            <span className="relative h-1 w-8 overflow-hidden rounded-full bg-border">
              <span
                className="absolute inset-y-0 left-0 rounded-full bg-current"
                style={{ width: `${ctxPct}%` }}
              />
            </span>
            ctx {ctxPct}%
          </span>
        )}

        {quotaParts.length > 0 && (
          <button
            type="button"
            onClick={() => setActiveView("quota")}
            title="Open Quota & Spend"
            className={cn(
              "hidden items-center gap-1 rounded-md border px-2 py-1 font-mono text-[11px] tabular-nums transition-colors cursor-pointer md:inline-flex",
              utilPct != null && utilPct >= 90
                ? "border-destructive/40 bg-destructive/10 text-destructive"
                : utilPct != null && utilPct >= 75
                  ? "border-amber-500/40 bg-amber-500/10 text-amber-500"
                  : "border-border bg-secondary/50 text-muted-foreground hover:text-foreground"
            )}
          >
            {quotaParts.join(" · ")}
          </button>
        )}

        <ConfigIssuesIndicator />
        <UpdateIndicator />

        <span
          title="WebSocket connection status"
          className="inline-flex items-center gap-1.5 rounded-full border border-border bg-secondary/50 px-2 py-1 font-mono text-[11px] text-muted-foreground sm:px-2.5"
        >
          <span
            className={cn(
              "h-1.5 w-1.5 rounded-full",
              connected ? "bg-emerald-500" : "bg-amber-500 animate-pulse"
            )}
          />
          <span className="hidden sm:inline">{connected ? "live" : "connecting"}</span>
        </span>

        {/* Mobile Overflow Menu (exposes Worktree, Rewind, Fork, Goal, Loop, Search, Quota) */}
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <Button
              variant="ghost"
              size="icon"
              aria-label="Session actions"
              className="min-h-10 min-w-10 md:hidden"
            >
              <MoreHorizontal className="h-4 w-4" />
            </Button>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content
              align="end"
              sideOffset={6}
              className="z-50 min-w-[210px] rounded-xl border border-border bg-popover p-1.5 text-popover-foreground shadow-xl"
            >
              {isLocalSession && activeSession?.worktree_path && (
                <>
                  <DropdownMenu.Label className="px-2 py-1 text-[10.5px] font-medium uppercase tracking-wider text-muted-foreground">
                    Worktree
                  </DropdownMenu.Label>
                  <DropdownMenu.Item
                    onSelect={() => openDiffReview(activeSession.id)}
                    className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
                  >
                    <FileDiff className="h-3.5 w-3.5 text-muted-foreground" />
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
                    className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
                  >
                    <GitMerge className="h-3.5 w-3.5 text-muted-foreground" />
                    Rebase & Merge
                  </DropdownMenu.Item>
                  <DropdownMenu.Item
                    onSelect={requestDiscardWorktree}
                    className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs text-destructive outline-none hover:bg-destructive/10 cursor-pointer"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                    Discard Worktree
                  </DropdownMenu.Item>
                  <DropdownMenu.Separator className="my-1 h-px bg-border" />
                </>
              )}

              {isLocalSession && (
                <>
                  <DropdownMenu.Item
                    onSelect={openRewindModal}
                    className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
                  >
                    <History className="h-3.5 w-3.5 text-muted-foreground" />
                    Checkpoints & Rewind
                  </DropdownMenu.Item>
                  <DropdownMenu.Item
                    onSelect={() => openThreadModal("fork", false)}
                    className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
                  >
                    <GitFork className="h-3.5 w-3.5 text-muted-foreground" />
                    Fork Session
                  </DropdownMenu.Item>
                  <DropdownMenu.Item
                    onSelect={() => setGoalModalOpen(true)}
                    className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
                  >
                    <Target className="h-3.5 w-3.5 text-muted-foreground" />
                    Configure /goal
                  </DropdownMenu.Item>
                  <DropdownMenu.Item
                    onSelect={() => setLoopModalOpen(true)}
                    className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
                  >
                    <Repeat className="h-3.5 w-3.5 text-muted-foreground" />
                    Configure /loop
                  </DropdownMenu.Item>
                  <DropdownMenu.Separator className="my-1 h-px bg-border" />
                </>
              )}

              <DropdownMenu.Item
                onSelect={() => setSearchOpen(true)}
                className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
              >
                <Search className="h-3.5 w-3.5 text-muted-foreground" />
                Search Transcripts
              </DropdownMenu.Item>
              <DropdownMenu.Item
                onSelect={() => setActiveView("quota")}
                className="flex min-h-9 items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
              >
                <span className="flex items-center gap-2">
                  <BarChart3 className="h-3.5 w-3.5 text-muted-foreground" />
                  Quota & Spend
                </span>
                {quotaParts.length > 0 && (
                  <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                    {quotaParts.join(" · ")}
                  </span>
                )}
              </DropdownMenu.Item>
              <DropdownMenu.Item
                onSelect={() => remote.setDevicesOpen(true)}
                className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
              >
                <Smartphone className="h-3.5 w-3.5 text-muted-foreground" />
                Devices &amp; Notifications
              </DropdownMenu.Item>
              <DropdownMenu.Item
                onSelect={() => setChannelsOpen(true)}
                className="flex min-h-9 items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
              >
                <span className="flex items-center gap-2">
                  <RadioTower className="h-3.5 w-3.5 text-muted-foreground" />
                  Channels
                </span>
                {channelInfo && (
                  <span
                    className={cn(
                      "font-mono text-[11px] tabular-nums",
                      channelInfo.attention > 0 ? "text-destructive" : "text-muted-foreground"
                    )}
                  >
                    {channelInfo.connected}/{channelInfo.configured}
                  </span>
                )}
              </DropdownMenu.Item>
              <DropdownMenu.Item
                onSelect={() => setUpdatesOpen(true)}
                className="flex min-h-9 items-center gap-2 rounded-md px-2.5 py-1.5 text-xs outline-none hover:bg-accent cursor-pointer"
              >
                <CircleArrowUp className="h-3.5 w-3.5 text-muted-foreground" />
                Updates
              </DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>

        {/* Mobile quick palette & inbox */}
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setPaletteOpen(true)}
          aria-label="Command palette"
          className="min-h-10 min-w-10 lg:hidden"
        >
          <Search className="h-4 w-4" />
        </Button>
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setInboxOpen(true)}
          aria-label="Inbox"
          className="relative min-h-10 min-w-10 lg:hidden"
        >
          <Inbox className="h-4 w-4" />
          {unreadInbox > 0 && (
            <span className="absolute right-1 top-1 flex h-4 min-w-4 items-center justify-center rounded-full bg-primary px-1 font-mono text-[10px] font-semibold text-primary-foreground tabular-nums">
              {unreadInbox}
            </span>
          )}
        </Button>
      </div>
    </header>
  );
}
