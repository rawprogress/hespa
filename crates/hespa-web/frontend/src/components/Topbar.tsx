import { ConfigIssuesIndicator } from "@/components/ConfigIssuesDialog";
import * as DropdownMenu from "@radix-ui/react-dropdown-menu";
import { BotAvatar } from "@/components/BotAvatar";
import { HespaMark } from "@/components/HespaMark";
import { PanelTrigger } from "@/components/shell/EdgePanels";
import { RollingNumber } from "@/components/motion/RollingNumber";
import {
  BarChart3,
  BellDot,
  ChevronDown,
  CircleArrowUp,
  Smartphone,
  FileDiff,
  GitBranch,
  GitFork,
  GitMerge,
  Hash,
  History,
  Inbox,
  MoreHorizontal,
  PanelLeft,
  PanelRight,
  RadioTower,
  Repeat,
  Search,
  Sparkles,
  Target,
  Trash2,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { UpdateIndicator } from "@/components/UpdateUI";
import { channelSummary } from "@/lib/channels";
import { missionTotal, useCockpit } from "@/lib/cockpit";
import { useChangeDirection } from "@/lib/motion";
import { usePanels } from "@/lib/panels";
import { engineUtilization } from "@/lib/quota";
import { isMacPlatform } from "@/lib/shortcuts";
import { useHespa } from "@/lib/store";
import { cn } from "@/lib/utils";
import { MENU_CONTENT, MENU_ITEM, MENU_ITEM_DANGER, MENU_LABEL, MENU_SEPARATOR } from "@/components/ui/menu";

/** Live counts next to the switcher: what waits on you and what is running. */
function CockpitPills() {
  const { activeView, setActiveView, sessionsByBot } = useHespa();
  const { needsYou, mission } = useCockpit();
  const waiting = needsYou?.items.length ?? 0;
  const urgent = needsYou?.items.filter((i) => i.urgency === "high").length ?? 0;
  const running =
    activeView === "mission_control" && mission
      ? missionTotal(mission)
      : Object.values(sessionsByBot)
          .flat()
          .filter((s) => s.status === "running" || s.status === "waiting_permission").length;
  const waitingChange = useChangeDirection(waiting);
  const PILL =
    "hespa-press hespa-pop relative inline-flex h-7 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full px-2.5 text-xs font-medium tabular-nums cursor-pointer";
  return (
    <>
      {waiting > 0 && (
        <button
          type="button"
          onClick={() => setActiveView("needs_you")}
          data-tip={`${waiting} waiting${urgent > 0 ? ` · ${urgent} blocking an agent` : ""}`}
          className={cn(
            PILL,
            urgent > 0 ? "bg-warning-soft text-warning hover:bg-warning-soft/80" : "bg-muted text-foreground hover:bg-accent"
          )}
        >
          {waitingChange.dir === "up" && <span key={waitingChange.key} aria-hidden className="hespa-ping-ring" />}
          <BellDot aria-hidden className="h-3.5 w-3.5" />
          <RollingNumber value={waiting} />
          <span className="hidden @3xl:inline"> need you</span>
          <span className="sr-only @3xl:hidden"> need you</span>
        </button>
      )}
      {running > 0 && (
        <button
          type="button"
          onClick={() => setActiveView("mission_control")}
          data-tip="Mission Control: everything running right now"
          className={cn(PILL, "hidden bg-signal-soft text-signal hover:bg-signal-soft/80 @xl:inline-flex")}
        >
          <span aria-hidden className="hespa-live-dot h-1.5 w-1.5 rounded-full bg-current" />
          <RollingNumber value={running} /> running
        </button>
      )}
    </>
  );
}

export function Topbar() {
  const {
    connected,
    setActiveView,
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
    rateLimit,
    quotaStats,
    postfach,
    proposals,
    pairingCodes,
    sendFrame,
    openRewindModal,
    openThreadModal,
    openDiffReview,
    confirmAction,
    setUpdatesOpen,
    setOnboardingOpen,
    remote,
    channelStatuses,
    setChannelsOpen,
  } = useHespa();
  const panels = usePanels();
  const mac = isMacPlatform();
  const channelCounts = channelSummary(channelStatuses);
  const channelInfo = channelCounts.configured > 0 ? channelCounts : null;

  const activeBot = bots.find((b) => b.id === activeBotId) || null;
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
  const cost = typeof quotaStats?.total_cost_usd === "number" ? quotaStats.total_cost_usd : null;
  const quotaParts: string[] = [];
  if (utilPct != null) quotaParts.push(`${Math.round(utilPct)}%`);
  if (cost != null && cost > 0) quotaParts.push(`$${cost.toFixed(2)}`);

  // Session actions in the phone menu act on the chat, which stays in the middle.
  const isLocalSession = !activeRoom && !activeRemote && Boolean(activeSession);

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

  const ICON_BTN = "min-h-10 min-w-10 md:min-h-0 md:min-w-0";
  const openNav = () => panels.open("left", "sticky");

  return (
    <header className="@container safe-top relative flex min-h-12 shrink-0 items-center justify-between gap-2 bg-background pl-[max(0.375rem,env(safe-area-inset-left))] pr-[max(0.375rem,env(safe-area-inset-right))] sm:px-2.5">
      {/* Left: navigation panel + where you are (opens the navigation too) */}
      <div className="flex min-w-0 items-center gap-1 sm:gap-1.5">
        <PanelTrigger side="left" label="Navigation">
          <PanelLeft className="h-[18px] w-[18px] md:h-4 md:w-4" />
        </PanelTrigger>

        {activeRoom ? (
          <button
            type="button"
            onClick={openNav}
            className="hespa-press flex h-8 min-w-0 items-center gap-1.5 rounded-full px-2.5 text-sm hover:bg-accent cursor-pointer"
          >
            <Hash aria-hidden className="h-4 w-4 shrink-0 text-subtle-foreground" />
            <span className="truncate font-semibold text-foreground">{activeRoom.name}</span>
            <span className="hidden text-xs text-subtle-foreground sm:inline">
              {activeRoom.bot_ids.length} bots
            </span>
          </button>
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
          <button
            type="button"
            onClick={openNav}
            data-tip="Switch bot or thread"
            className="hespa-press flex h-8 min-w-0 items-center gap-2 rounded-full pl-1 pr-2 text-sm hover:bg-accent cursor-pointer"
          >
            <BotAvatar
              name={activeBot.name}
              status={
                activeSession.status === "waiting_permission"
                  ? "waiting"
                  : activeSession.status === "running"
                    ? "running"
                    : null
              }
              className="h-6 w-6"
            />
            <span className="hidden shrink-0 truncate text-muted-foreground @lg:inline" translate="no">
              {activeBot.name}
            </span>
            <span aria-hidden className="hidden text-subtle-foreground @lg:inline">/</span>
            <span className="truncate font-medium text-foreground">
              {activeSession.title || (activeSession.kind === "main" ? "Main" : "Thread")}
            </span>
            {activeSession.worktree_path && (
              <GitBranch aria-label="Worktree" className="h-3.5 w-3.5 shrink-0 text-subtle-foreground" />
            )}
            <ChevronDown aria-hidden className="h-3.5 w-3.5 shrink-0 text-subtle-foreground" />
          </button>
        ) : (
          <span className="flex items-center gap-2 pl-1 text-sm font-semibold text-foreground">
            <HespaMark className="h-5 w-5" />
            Hespa
          </span>
        )}
      </div>

      {/* Right: live counts, search, status, the session panel */}
      <div className="flex shrink-0 items-center gap-0.5 sm:gap-1">
        <CockpitPills />

        <button
          type="button"
          onClick={() => setPaletteOpen(true)}
          className="hespa-press hidden h-8 items-center gap-2 rounded-lg px-2.5 text-sm text-subtle-foreground hover:bg-accent hover:text-foreground cursor-pointer md:inline-flex"
        >
          <Search aria-hidden className="h-4 w-4" />
          <span className="hidden @4xl:inline">Search</span>
          <kbd className="hidden items-center rounded-[4px] border border-border px-1 text-2xs text-subtle-foreground @4xl:inline-flex">
            {mac ? "⌘K" : "Ctrl K"}
          </kbd>
          <span className="sr-only @4xl:hidden">Command palette</span>
        </button>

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
              <DropdownMenu.Item onSelect={() => setOnboardingOpen(true)} className={MENU_ITEM}>
                <Sparkles />
                Run Onboarding Again
              </DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>

        {/* Phones: palette + inbox within reach of the header */}
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setPaletteOpen(true)}
          aria-label="Command palette"
          className={cn(ICON_BTN, "md:hidden")}
        >
          <Search className="h-[18px] w-[18px]" />
        </Button>
        <Button
          variant="ghost"
          size="icon"
          onClick={() => setInboxOpen(true)}
          aria-label="Inbox"
          className={cn(ICON_BTN, "relative md:hidden")}
        >
          <Inbox className="h-[18px] w-[18px]" />
          {unreadInbox > 0 && (
            <span className="absolute right-1.5 top-1.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-signal px-1 text-[10px] font-semibold text-signal-foreground tabular-nums">
              {unreadInbox}
            </span>
          )}
        </Button>

        <PanelTrigger side="right" label="Session panel">
          <PanelRight className="h-[18px] w-[18px] md:h-4 md:w-4" />
        </PanelTrigger>
      </div>
    </header>
  );
}
