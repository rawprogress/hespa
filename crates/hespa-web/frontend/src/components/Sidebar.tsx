import {
  Activity,
  BarChart3,
  BookMarked,
  BookOpen,
  Bot as BotIcon,
  Box,
  Brain,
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
  Plus,
  RefreshCw,
  Search,
  Server,
  Settings2,
  Sun,
  Trash2,
  Webhook,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { shortEngine } from "@/lib/format";
import { THEME_MODES, isDarkTheme, useHespa } from "@/lib/store";
import type { ActiveView, SessionStatus } from "@/lib/types";
import { cn } from "@/lib/utils";

function StatusDot({ status }: { status: SessionStatus }) {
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

const WORKSPACE_NAV: { id: ActiveView; label: string; icon: typeof Kanban }[] = [
  { id: "kanban", label: "Kanban", icon: Kanban },
  { id: "playbooks", label: "Playbooks", icon: BookMarked },
  { id: "memory", label: "Memory", icon: Brain },
  { id: "jobs", label: "Routines", icon: Clock },
  { id: "hooks", label: "Hooks", icon: Webhook },
  { id: "library", label: "Library", icon: Layers },
  { id: "knowledge", label: "Docs", icon: BookOpen },
  { id: "audit", label: "Audit", icon: Activity },
  { id: "quota", label: "Quota", icon: BarChart3 },
];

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
          <span className="grid h-6 w-6 shrink-0 place-items-center rounded-md border border-border bg-primary text-[11px] font-bold font-mono text-primary-foreground">
            H
          </span>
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
                          {shortEngine(bot.engine)}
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
                      {sessions.map((sess) => {
                        const isActive =
                          activeView === "chat" &&
                          !activeRoomId &&
                          !activeRemote &&
                          activeSessionId === sess.id;
                        return (
                          <button
                            key={sess.id}
                            type="button"
                            onClick={() => selectSession(bot.id, sess.id)}
                            className={cn(
                              "group flex min-h-9 w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-[13px] transition-colors cursor-pointer sm:min-h-0",
                              isActive
                                ? "bg-sidebar-accent text-sidebar-accent-foreground font-medium"
                                : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
                            )}
                          >
                            <span className="flex min-w-0 items-center gap-2">
                              <StatusDot status={sess.status} />
                              {sess.worktree_path && (
                                <GitBranch className="h-3 w-3 shrink-0 text-sky-400" />
                              )}
                              <span className="truncate">
                                {sess.title || (sess.kind === "main" ? "Main" : "Thread")}
                              </span>
                            </span>
                            {sess.unread_count > 0 && (
                              <span className="rounded-full bg-primary px-1.5 py-0.2 font-mono text-[10px] font-semibold text-primary-foreground tabular-nums">
                                {sess.unread_count}
                              </span>
                            )}
                          </button>
                        );
                      })}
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
            <span>Rooms</span>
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
                              {shortEngine(rb.engine)}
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
        {WORKSPACE_NAV.map((item) => {
          const Icon = item.icon;
          const isActive = activeView === item.id;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => setActiveView(item.id)}
              className={cn(
                "flex min-h-9 items-center justify-between gap-1.5 rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors cursor-pointer sm:min-h-0",
                isActive
                  ? "bg-sidebar-accent text-sidebar-accent-foreground"
                  : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
              )}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Icon className="h-3.5 w-3.5 shrink-0" />
                <span className="truncate">{item.label}</span>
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
            "flex min-h-9 items-center justify-between gap-1.5 rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors cursor-pointer sm:min-h-0",
            evolutionOpen
              ? "bg-sidebar-accent text-sidebar-accent-foreground"
              : "text-muted-foreground hover:bg-sidebar-accent/60 hover:text-foreground"
          )}
        >
          <span className="flex min-w-0 items-center gap-1.5">
            <Dna className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate">Evolution</span>
          </span>
          {evolutionBadge > 0 && (
            <span className="rounded-full bg-primary/15 px-1.5 font-mono text-[10px] font-semibold text-foreground tabular-nums">
              {evolutionBadge}
            </span>
          )}
        </button>
      </nav>
    </div>
  );
}
