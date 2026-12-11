import { Command } from "cmdk";
import {
  AlertTriangle,
  Keyboard,
  Activity,
  BarChart3,
  Bell,
  BellDot,
  BookMarked,
  BookOpen,
  Bot as BotIcon,
  ClipboardList,
  Brain,
  CircleArrowUp,
  Clock,
  Dna,
  GitBranch,
  GitFork,
  GitPullRequest,
  Hash,
  History,
  Inbox,
  Kanban,
  ListChecks,
  Layers,
  Moon,
  Plus,
  QrCode,
  Radar,
  RadioTower,
  Send,
  Repeat,
  RotateCcw,
  Search,
  Server,
  Settings2,
  Smartphone,
  Link2,
  Network,
  Sparkles,
  Sun,
  Target,
  Trash2,
  Undo2,
  Webhook,
  Database,
} from "lucide-react";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { botEngineTag, formatModelOption, modelsForEngine } from "@/lib/format";
import { botEndpoint, endpointModelOptions } from "@/lib/endpoint";
import { THEME_MODES, isDarkTheme, useBackgroundTasks, useHespa } from "@/lib/store";

export function CommandPalette() {
  const {
    paletteOpen,
    setPaletteOpen,
    setActiveView,
    setInboxOpen,
    setEvolutionOpen,
    setCreateBotOpen,
    setOnboardingOpen,
    setEditingBot,
    deleteBot,
    setSearchOpen,
    setGoalModalOpen,
    setLoopModalOpen,
    openRemind,
    confirmAction,
    openThreadModal,
    setCreateRoomOpen,
    setAddHostOpen,
    openRewindModal,
    undoRewind,
    theme,
    setTheme,
    toggleTheme,
    bots,
    engines,
    sessionsByBot,
    rooms,
    remoteHosts,
    selectSession,
    selectRoom,
    selectRemoteBot,
    activeBotId,
    activeSessionId,
    sendChatInput,
    updateActiveBot,
    setUpdatesOpen,
    setShortcutsOpen,
    setConfigIssuesOpen,
    recheckConfig,
    maintenance,
    setChannelsOpen,
    setIdentityOpen,
    remote,
    hub,
    openKanbanShipDialog,
    setRecipesOpen,
    setLibraryCatalogRequested,
    endpointModels,
  } = useHespa();

  const { setTasksDialogOpen } = useBackgroundTasks();

  const run = (fn: () => void) => {
    setPaletteOpen(false);
    fn();
  };

  const activeBot = bots.find((b) => b.id === activeBotId) || null;
  const activeEndpoint = botEndpoint(activeBot);
  const activeBotModels = !activeBot
    ? []
    : activeEndpoint
      ? endpointModelOptions(endpointModels, activeEndpoint.baseUrl)
      : modelsForEngine(engines, activeBot.engine);

  return (
    <Dialog open={paletteOpen} onOpenChange={setPaletteOpen}>
      <DialogContent hideClose className="max-w-xl gap-0 overflow-hidden p-0">
        <DialogTitle className="sr-only">Command Palette</DialogTitle>
        <Command className="flex flex-col bg-popover text-popover-foreground">
          <div className="flex items-center gap-2 border-b border-border px-3.5 py-2.5">
            <Search className="h-4 w-4 shrink-0 text-muted-foreground" />
            <Command.Input
              placeholder="Type a command, view, bot, or session…"
              className="w-full bg-transparent text-sm text-foreground placeholder:text-muted-foreground focus:outline-none"
            />
            <span className="rounded border border-border bg-secondary px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
              Esc
            </span>
          </div>

          <Command.List className="max-h-[380px] overflow-y-auto p-1.5">
            <Command.Empty className="py-8 text-center text-xs text-muted-foreground">
              No matching commands.
            </Command.Empty>

            <Command.Group
              heading="Workspace Views"
              className="px-1 py-1 text-[11px] font-medium text-muted-foreground [&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pb-1"
            >
              <Command.Item
                value="needs you waiting attention permissions questions plan reviews blocked approvals cockpit"
                onSelect={() => run(() => setActiveView("needs_you"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <BellDot className="h-4 w-4 text-muted-foreground" />
                Needs You
              </Command.Item>
              <Command.Item
                value="mission control running turns goals loops jobs background tasks stop interrupt cockpit"
                onSelect={() => run(() => setActiveView("mission_control"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Radar className="h-4 w-4 text-muted-foreground" />
                Mission Control
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("kanban"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Kanban className="h-4 w-4 text-muted-foreground" />
                Kanban Board
              </Command.Item>
              <Command.Item
                value="epic report digest morning summary pr ci merge blockers kanban"
                onSelect={() =>
                  run(() => {
                    setActiveView("kanban");
                    openKanbanShipDialog("report");
                  })
                }
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <ClipboardList className="h-4 w-4 text-muted-foreground" />
                Epic Report
              </Command.Item>
              <Command.Item
                value="board ship settings pr pull request auto-merge draft labels review rounds ci kanban"
                onSelect={() =>
                  run(() => {
                    setActiveView("kanban");
                    openKanbanShipDialog("settings");
                  })
                }
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <GitPullRequest className="h-4 w-4 text-muted-foreground" />
                Board Ship Settings
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("playbooks"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <BookMarked className="h-4 w-4 text-muted-foreground" />
                AI Playbooks (Multi-Media Handbooks)
              </Command.Item>
              <Command.Item
                value="cognitive memory facts recall review export forget delete"
                onSelect={() => run(() => setActiveView("memory"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Brain className="h-4 w-4 text-muted-foreground" />
                Cognitive Memory
              </Command.Item>
              <Command.Item
                value="routines jobs scheduled triggers cron automation run history presets"
                onSelect={() => run(() => setActiveView("jobs"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Clock className="h-4 w-4 text-muted-foreground" />
                Routines &amp; Jobs
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("hooks"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Webhook className="h-4 w-4 text-muted-foreground" />
                Event Hooks & Webhooks
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("library"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Layers className="h-4 w-4 text-muted-foreground" />
                Skills & MCP Library
              </Command.Item>
              <Command.Item
                value="catalog mcp skill recipes github playwright calendar mail obsidian home assistant"
                onSelect={() =>
                  run(() => {
                    setLibraryCatalogRequested(true);
                    setActiveView("library");
                  })
                }
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Layers className="h-4 w-4 text-muted-foreground" />
                MCP &amp; Skill Catalog
              </Command.Item>
              <Command.Item
                value="routine recipes gallery morning briefing ci triage dependency audit pr review home server memory review"
                onSelect={() => run(() => setRecipesOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Layers className="h-4 w-4 text-muted-foreground" />
                Routine Recipes
              </Command.Item>
              <Command.Item
                value="evolution evolve recursive self improvement skills code archive pareto ace gepa dgm hgm"
                onSelect={() => run(() => setEvolutionOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Dna className="h-4 w-4 text-muted-foreground" />
                Evolution (Skills &amp; Code Archive)
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("knowledge"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <BookOpen className="h-4 w-4 text-muted-foreground" />
                Shared Knowledge Docs
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("audit"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Activity className="h-4 w-4 text-muted-foreground" />
                Live Audit Trail
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("quota"))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <BarChart3 className="h-4 w-4 text-muted-foreground" />
                Quota & Spend
              </Command.Item>
              <Command.Item
                keywords={["subagents", "agents", "tasks", "monitor", "shell"]}
                onSelect={() => run(() => setTasksDialogOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <ListChecks className="h-4 w-4 text-muted-foreground" />
                Background tasks
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setInboxOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Inbox className="h-4 w-4 text-muted-foreground" />
                Inbox & Proposals
              </Command.Item>
            </Command.Group>

            <Command.Group
              heading="Actions"
              className="px-1 py-1 text-[11px] font-medium text-muted-foreground [&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pb-1"
            >
              <Command.Item
                onSelect={() => run(() => setSearchOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Search className="h-4 w-4 text-muted-foreground" />
                Search Transcript History
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setGoalModalOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Target className="h-4 w-4 text-muted-foreground" />
                Configure Autonomous /goal
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setLoopModalOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Repeat className="h-4 w-4 text-muted-foreground" />
                Configure Recurring /loop
              </Command.Item>
              <Command.Item
                value="remind me reminder schedule one-shot at alarm later"
                onSelect={() => run(() => openRemind())}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Bell className="h-4 w-4 text-muted-foreground" />
                Remind Me…
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setCreateBotOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Plus className="h-4 w-4 text-muted-foreground" />
                New Bot
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => remote.openPairing())}
                keywords={["pair", "phone", "mobile", "qr", "device", "login"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <QrCode className="h-4 w-4 text-muted-foreground" />
                Pair a Phone
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => remote.setDevicesOpen(true))}
                keywords={["devices", "sessions", "sign out", "notifications", "push", "quiet hours"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Smartphone className="h-4 w-4 text-muted-foreground" />
                Devices &amp; Notifications
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setChannelsOpen(true))}
                keywords={["channels", "bridges", "telegram", "discord", "slack", "matrix", "signal", "email", "status"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <RadioTower className="h-4 w-4 text-muted-foreground" />
                Channels
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => sendChatInput("/send", []))}
                keywords={["send", "telegram", "discord", "slack", "matrix", "signal", "email", "forward", "share", "reply"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Send className="h-4 w-4 text-muted-foreground" />
                Send to Channel…
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setIdentityOpen(true))}
                keywords={["identity", "link", "telegram", "discord", "slack", "same person", "handoff"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Link2 className="h-4 w-4 text-muted-foreground" />
                Linked Chat Identities
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => hub.setHubOpen(true))}
                keywords={["hub", "peers", "hosts", "bot@host", "remote inbox", "peer tokens", "bridges"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Network className="h-4 w-4 text-muted-foreground" />
                Hub (@bot@host)
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setShortcutsOpen(true))}
                keywords={["keyboard", "shortcuts", "hotkeys", "keys", "help"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Keyboard className="h-4 w-4 text-muted-foreground" />
                Keyboard Shortcuts
              </Command.Item>
              <Command.Item
                onSelect={() =>
                  run(() => {
                    setConfigIssuesOpen(true);
                    recheckConfig();
                  })
                }
                keywords={["config", "toml", "validate", "unknown key", "typo", "settings", "doctor", "schema"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <AlertTriangle className="h-4 w-4 text-muted-foreground" />
                Config Problems
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => maintenance.setMaintenanceOpen(true))}
                keywords={["maintenance", "retention", "prune", "cleanup", "vacuum", "database", "disk", "settings", "doctor"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Database className="h-4 w-4 text-muted-foreground" />
                Maintenance &amp; Retention
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setUpdatesOpen(true))}
                keywords={["update", "upgrade", "version", "release", "what's new"]}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <CircleArrowUp className="h-4 w-4 text-muted-foreground" />
                Updates
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setOnboardingOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Sparkles className="h-4 w-4 text-muted-foreground" />
                Setup &amp; Onboarding Wizard
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => openThreadModal("thread", false))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Plus className="h-4 w-4 text-muted-foreground" />
                New Sub-Thread
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => openThreadModal("thread", true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <GitBranch className="h-4 w-4 text-muted-foreground" />
                New Git Worktree Thread
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => openThreadModal("fork", false))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <GitFork className="h-4 w-4 text-muted-foreground" />
                Fork Active Session
              </Command.Item>
              <Command.Item
                onSelect={() => run(openRewindModal)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <History className="h-4 w-4 text-muted-foreground" />
                Checkpoints & Rewind
              </Command.Item>
              <Command.Item
                onSelect={() => run(undoRewind)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Undo2 className="h-4 w-4 text-muted-foreground" />
                Undo Last Restore
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setCreateRoomOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Hash className="h-4 w-4 text-muted-foreground" />
                New War-Room
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setAddHostOpen(true))}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                <Server className="h-4 w-4 text-muted-foreground" />
                Add Remote Tailscale Host
              </Command.Item>
              <Command.Item
                onSelect={() => run(toggleTheme)}
                className="flex items-center gap-2 rounded-md px-2.5 py-2 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
              >
                {isDarkTheme(theme) ? (
                  <Sun className="h-4 w-4 text-muted-foreground" />
                ) : (
                  <Moon className="h-4 w-4 text-muted-foreground" />
                )}
                Cycle Theme ({THEME_MODES.find((t) => t.id === theme)?.label ?? theme})
              </Command.Item>
            </Command.Group>

            <Command.Group
              heading="Appearance Themes"
              className="px-1 py-1 text-[11px] font-medium text-muted-foreground [&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pb-1"
            >
              {THEME_MODES.map((t) => (
                <Command.Item
                  key={t.id}
                  value={`theme ${t.id} ${t.label}`}
                  onSelect={() =>
                    run(() => {
                      setTheme(t.id);
                    })
                  }
                  className="flex items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                >
                  <span className="flex items-center gap-2">
                    <span
                      className="h-3 w-3 rounded-full border border-border"
                      style={{ backgroundColor: t.metaColor }}
                    />
                    {t.label}
                  </span>
                  {theme === t.id && (
                    <span className="font-mono text-[10px] text-muted-foreground">active</span>
                  )}
                </Command.Item>
              ))}
            </Command.Group>

            {activeBot && (
              <Command.Group
                heading={`Active Bot (${activeBot.name})`}
                className="px-1 py-1 text-[11px] font-medium text-muted-foreground [&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pb-1"
              >
                <Command.Item
                  onSelect={() => run(() => setEditingBot(activeBot))}
                  className="flex items-center gap-2 rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                >
                  <Settings2 className="h-4 w-4 text-muted-foreground" />
                  Edit Bot ({activeBot.name})
                </Command.Item>
                <Command.Item
                  onSelect={() =>
                    run(() =>
                      confirmAction({
                        title: `Delete Bot "${activeBot.name}"`,
                        description: `Delete bot "${activeBot.name}" and its session records? Workspace files on disk are preserved.`,
                        confirmLabel: "Delete Bot",
                        destructive: true,
                        onConfirm: () => deleteBot(activeBot.id),
                      })
                    )
                  }
                  className="flex items-center gap-2 rounded-md px-2.5 py-1.5 text-[13px] text-destructive aria-selected:bg-accent cursor-pointer"
                >
                  <Trash2 className="h-4 w-4" />
                  Delete Bot ({activeBot.name})
                </Command.Item>
                {activeSessionId && (
                  <Command.Item
                    value="clear session context reset fresh"
                    onSelect={() => run(() => sendChatInput("/clear", []))}
                    className="flex items-center gap-2 rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                  >
                    <RotateCcw className="h-4 w-4 text-muted-foreground" />
                    Clear Session Context (/clear)
                  </Command.Item>
                )}
                <Command.Item
                  key="model-default"
                  value="model default engine default"
                  onSelect={() =>
                    run(() => updateActiveBot({ model: null }, "Model → default"))
                  }
                  className="flex items-center justify-between rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                >
                  <span>Model → default</span>
                  <span className="font-mono text-[11px] text-muted-foreground">
                    {activeBot.name}
                  </span>
                </Command.Item>
                {activeBotModels.map((m) => {
                  const label = formatModelOption(m);
                  return (
                    <Command.Item
                      key={`model-${m.id}`}
                      value={`model ${m.display_name} ${m.id}`}
                      onSelect={() =>
                        run(() => updateActiveBot({ model: m.id }, `Model → ${label}`))
                      }
                      className="flex items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                    >
                      <span className="truncate">Model → {label}</span>
                      <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
                        {m.id !== label ? m.id : activeBot.name}
                      </span>
                    </Command.Item>
                  );
                })}
              </Command.Group>
            )}

            {bots.length > 0 && (
              <Command.Group
                heading="Sessions"
                className="px-1 py-1 text-[11px] font-medium text-muted-foreground [&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pb-1"
              >
                {bots.flatMap((b) =>
                  (sessionsByBot[b.id] || []).map((s) => (
                    <Command.Item
                      key={s.id}
                      onSelect={() => run(() => selectSession(b.id, s.id))}
                      className="flex items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                    >
                      <span className="flex items-center gap-2">
                        <BotIcon className="h-3.5 w-3.5 text-muted-foreground" />
                        {b.name} / {s.title || "Main"}
                      </span>
                      <span className="font-mono text-[11px] text-muted-foreground">
                        {botEngineTag(b)}
                      </span>
                    </Command.Item>
                  ))
                )}
              </Command.Group>
            )}

            {rooms.length > 0 && (
              <Command.Group
                heading="War-Rooms (experimental)"
                className="px-1 py-1 text-[11px] font-medium text-muted-foreground [&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pb-1"
              >
                {rooms.map((r) => (
                  <Command.Item
                    key={r.id}
                    onSelect={() => run(() => selectRoom(r.id))}
                    className="flex items-center justify-between rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                  >
                    <span># {r.name}</span>
                    <span className="font-mono text-[11px] text-muted-foreground">
                      {r.bot_ids.length} bots
                    </span>
                  </Command.Item>
                ))}
              </Command.Group>
            )}

            {remoteHosts.some((rh) => rh.bots.length > 0) && (
              <Command.Group
                heading="Remote Hosts"
                className="px-1 py-1 text-[11px] font-medium text-muted-foreground [&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pb-1"
              >
                {remoteHosts.flatMap((rh) => {
                  const hn = rh.host.name || rh.host.tailscale_name || "peer";
                  return rh.bots.map((rb) => (
                    <Command.Item
                      key={`${rh.host.id}-${rb.id}`}
                      onSelect={() => run(() => selectRemoteBot(hn, rb.id, rb.name))}
                      className="flex items-center justify-between rounded-md px-2.5 py-1.5 text-[13px] text-foreground aria-selected:bg-accent cursor-pointer"
                    >
                      <span>
                        {hn}/{rb.name}
                      </span>
                      <span className="font-mono text-[11px] text-muted-foreground">
                        {rh.connected ? "live" : "offline"}
                      </span>
                    </Command.Item>
                  ));
                })}
              </Command.Group>
            )}
          </Command.List>

          <div className="flex items-center justify-between border-t border-border px-3.5 py-2 text-[11px] text-muted-foreground">
            <span>↑↓ navigate · Enter run</span>
            <span>Esc close</span>
          </div>
        </Command>
      </DialogContent>
    </Dialog>
  );
}
