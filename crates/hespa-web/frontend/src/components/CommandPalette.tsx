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
  PanelLeft,
  PanelRight,
} from "lucide-react";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { botEngineTag, formatModelOption, modelsForEngine } from "@/lib/format";
import { botEndpoint, endpointModelOptions } from "@/lib/endpoint";
import { usePanels } from "@/lib/panels";
import { isMacPlatform } from "@/lib/shortcuts";
import { THEME_MODES, isDarkTheme, useBackgroundTasks, useHespa } from "@/lib/store";

const modKey = isMacPlatform() ? "⌘" : "Ctrl+";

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
  const panels = usePanels();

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
      <DialogContent
        hideClose
        sheet={false}
        className="hespa-instant top-[14vh] max-w-[640px] translate-y-0 gap-0 overflow-hidden p-0 sm:p-0 max-sm:top-[max(0.5rem,env(safe-area-inset-top))] max-sm:w-[calc(100vw-16px)] max-sm:max-h-[calc(100dvh-1rem)]"
      >
        <DialogTitle className="sr-only">Command Palette</DialogTitle>
        <Command className="flex min-h-0 flex-col bg-popover text-popover-foreground" loop>
          <div className="flex h-12 items-center gap-2.5 border-b border-border px-4">
            <Search className="h-4 w-4 shrink-0 text-subtle-foreground" />
            <Command.Input
              placeholder="Type a command, view, bot, or session…"
              className="h-full w-full bg-transparent text-base text-foreground placeholder:text-subtle-foreground focus:outline-none focus-visible:outline-none"
            />
            <kbd className="hidden shrink-0 rounded-[4px] border border-border px-1.5 text-2xs leading-5 text-subtle-foreground sm:inline">
              Esc
            </kbd>
          </div>

          <Command.List className="max-h-[min(420px,calc(100dvh-10rem))] overflow-y-auto overscroll-contain p-1.5">
            <Command.Empty className="py-10 text-center text-sm text-muted-foreground">
              No matching commands.
            </Command.Empty>

            <Command.Group
              heading="Workspace Views"
              className="py-1 text-2xs font-medium text-subtle-foreground [&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pb-1.5 [&_[cmdk-group-heading]]:pt-2"
            >
              <Command.Item
                value="needs you waiting attention permissions questions plan reviews blocked approvals cockpit"
                onSelect={() => run(() => setActiveView("needs_you"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <BellDot className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Needs You
              </Command.Item>
              <Command.Item
                value="mission control running turns goals loops jobs background tasks stop interrupt cockpit"
                onSelect={() => run(() => setActiveView("mission_control"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Radar className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Mission Control
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("kanban"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Kanban className="h-4 w-4 shrink-0 text-subtle-foreground" />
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
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <ClipboardList className="h-4 w-4 shrink-0 text-subtle-foreground" />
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
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <GitPullRequest className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Board Ship Settings
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("playbooks"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <BookMarked className="h-4 w-4 shrink-0 text-subtle-foreground" />
                AI Playbooks (Multi-Media Handbooks)
              </Command.Item>
              <Command.Item
                value="cognitive memory facts recall review export forget delete"
                onSelect={() => run(() => setActiveView("memory"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Brain className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Cognitive Memory
              </Command.Item>
              <Command.Item
                value="routines jobs scheduled triggers cron automation run history presets"
                onSelect={() => run(() => setActiveView("jobs"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Clock className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Routines &amp; Jobs
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("hooks"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Webhook className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Event Hooks & Webhooks
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("library"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Layers className="h-4 w-4 shrink-0 text-subtle-foreground" />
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
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Layers className="h-4 w-4 shrink-0 text-subtle-foreground" />
                MCP &amp; Skill Catalog
              </Command.Item>
              <Command.Item
                value="routine recipes gallery morning briefing ci triage dependency audit pr review home server memory review"
                onSelect={() => run(() => setRecipesOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Layers className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Routine Recipes
              </Command.Item>
              <Command.Item
                value="evolution evolve recursive self improvement skills code archive pareto ace gepa dgm hgm"
                onSelect={() => run(() => setEvolutionOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Dna className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Evolution (Skills &amp; Code Archive)
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("knowledge"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <BookOpen className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Shared Knowledge Docs
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("audit"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Activity className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Live Audit Trail
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setActiveView("quota"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <BarChart3 className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Quota & Spend
              </Command.Item>
              <Command.Item
                keywords={["subagents", "agents", "tasks", "monitor", "shell"]}
                onSelect={() => run(() => setTasksDialogOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <ListChecks className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Background tasks
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setInboxOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Inbox className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Inbox & Proposals
              </Command.Item>
            </Command.Group>

            <Command.Group
              heading="Actions"
              className="py-1 text-2xs font-medium text-subtle-foreground [&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pb-1.5 [&_[cmdk-group-heading]]:pt-2"
            >
              <Command.Item
                value="navigation panel sidebar bots threads"
                onSelect={() => run(() => panels.open("left"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <PanelLeft className="h-4 w-4 shrink-0 text-subtle-foreground" />
                <span className="flex-1">Open Navigation Panel</span>
                <kbd className="hidden text-2xs text-subtle-foreground sm:inline">{modKey}B</kbd>
              </Command.Item>
              <Command.Item
                value="session panel inspector context model tasks"
                onSelect={() => run(() => panels.open("right"))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <PanelRight className="h-4 w-4 shrink-0 text-subtle-foreground" />
                <span className="flex-1">Open Session Panel</span>
                <kbd className="hidden text-2xs text-subtle-foreground sm:inline">{modKey}I</kbd>
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setSearchOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Search className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Search Transcript History
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setGoalModalOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Target className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Configure Autonomous /goal
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setLoopModalOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Repeat className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Configure Recurring /loop
              </Command.Item>
              <Command.Item
                value="remind me reminder schedule one-shot at alarm later"
                onSelect={() => run(() => openRemind())}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Bell className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Remind Me…
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setCreateBotOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Plus className="h-4 w-4 shrink-0 text-subtle-foreground" />
                New Bot
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => remote.openPairing())}
                keywords={["pair", "phone", "mobile", "qr", "device", "login"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <QrCode className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Pair a Phone
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => remote.setDevicesOpen(true))}
                keywords={["devices", "sessions", "sign out", "notifications", "push", "quiet hours"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Smartphone className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Devices &amp; Notifications
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setChannelsOpen(true))}
                keywords={["channels", "bridges", "telegram", "discord", "slack", "matrix", "signal", "email", "status"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <RadioTower className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Channels
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => sendChatInput("/send", []))}
                keywords={["send", "telegram", "discord", "slack", "matrix", "signal", "email", "forward", "share", "reply"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Send className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Send to Channel…
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setIdentityOpen(true))}
                keywords={["identity", "link", "telegram", "discord", "slack", "same person", "handoff"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Link2 className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Linked Chat Identities
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => hub.setHubOpen(true))}
                keywords={["hub", "peers", "hosts", "bot@host", "remote inbox", "peer tokens", "bridges"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Network className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Hub (@bot@host)
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setShortcutsOpen(true))}
                keywords={["keyboard", "shortcuts", "hotkeys", "keys", "help"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Keyboard className="h-4 w-4 shrink-0 text-subtle-foreground" />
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
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <AlertTriangle className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Config Problems
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => maintenance.setMaintenanceOpen(true))}
                keywords={["maintenance", "retention", "prune", "cleanup", "vacuum", "database", "disk", "settings", "doctor"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Database className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Maintenance &amp; Retention
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setUpdatesOpen(true))}
                keywords={["update", "upgrade", "version", "release", "what's new"]}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <CircleArrowUp className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Updates
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setOnboardingOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Sparkles className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Setup &amp; Onboarding Wizard
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => openThreadModal("thread", false))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Plus className="h-4 w-4 shrink-0 text-subtle-foreground" />
                New Sub-Thread
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => openThreadModal("thread", true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <GitBranch className="h-4 w-4 shrink-0 text-subtle-foreground" />
                New Git Worktree Thread
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => openThreadModal("fork", false))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <GitFork className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Fork Active Session
              </Command.Item>
              <Command.Item
                onSelect={() => run(openRewindModal)}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <History className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Checkpoints & Rewind
              </Command.Item>
              <Command.Item
                onSelect={() => run(undoRewind)}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Undo2 className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Undo Last Restore
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setCreateRoomOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Hash className="h-4 w-4 shrink-0 text-subtle-foreground" />
                New War-Room
              </Command.Item>
              <Command.Item
                onSelect={() => run(() => setAddHostOpen(true))}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                <Server className="h-4 w-4 shrink-0 text-subtle-foreground" />
                Add Remote Tailscale Host
              </Command.Item>
              <Command.Item
                onSelect={() => run(toggleTheme)}
                className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
              >
                {isDarkTheme(theme) ? (
                  <Sun className="h-4 w-4 shrink-0 text-subtle-foreground" />
                ) : (
                  <Moon className="h-4 w-4 shrink-0 text-subtle-foreground" />
                )}
                Cycle Theme ({THEME_MODES.find((t) => t.id === theme)?.label ?? theme})
              </Command.Item>
            </Command.Group>

            <Command.Group
              heading="Appearance Themes"
              className="py-1 text-2xs font-medium text-subtle-foreground [&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pb-1.5 [&_[cmdk-group-heading]]:pt-2"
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
                  className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9 justify-between"
                >
                  <span className="flex items-center gap-2">
                    <span
                      className="h-3 w-3 rounded-full border border-border"
                      style={{ backgroundColor: t.metaColor }}
                    />
                    {t.label}
                  </span>
                  {theme === t.id && (
                    <span className="text-2xs text-subtle-foreground">active</span>
                  )}
                </Command.Item>
              ))}
            </Command.Group>

            {activeBot && (
              <Command.Group
                heading={`Active Bot (${activeBot.name})`}
                className="py-1 text-2xs font-medium text-subtle-foreground [&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pb-1.5 [&_[cmdk-group-heading]]:pt-2"
              >
                <Command.Item
                  onSelect={() => run(() => setEditingBot(activeBot))}
                  className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
                >
                  <Settings2 className="h-4 w-4 shrink-0 text-subtle-foreground" />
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
                  className="flex items-center gap-2 rounded-md px-2.5 py-1.5 text-sm text-destructive aria-selected:bg-accent cursor-pointer"
                >
                  <Trash2 className="h-4 w-4" />
                  Delete Bot ({activeBot.name})
                </Command.Item>
                {activeSessionId && (
                  <Command.Item
                    value="clear session context reset fresh"
                    onSelect={() => run(() => sendChatInput("/clear", []))}
                    className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9"
                  >
                    <RotateCcw className="h-4 w-4 shrink-0 text-subtle-foreground" />
                    Clear Session Context (/clear)
                  </Command.Item>
                )}
                <Command.Item
                  key="model-default"
                  value="model default engine default"
                  onSelect={() =>
                    run(() => updateActiveBot({ model: null }, "Model → default"))
                  }
                  className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9 justify-between"
                >
                  <span>Model → default</span>
                  <span className="text-2xs text-subtle-foreground">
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
                      className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9 justify-between"
                    >
                      <span className="truncate">Model → {label}</span>
                      <span className="shrink-0 font-mono text-2xs text-subtle-foreground">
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
                className="py-1 text-2xs font-medium text-subtle-foreground [&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pb-1.5 [&_[cmdk-group-heading]]:pt-2"
              >
                {bots.flatMap((b) =>
                  (sessionsByBot[b.id] || []).map((s) => (
                    <Command.Item
                      key={s.id}
                      onSelect={() => run(() => selectSession(b.id, s.id))}
                      className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9 justify-between"
                    >
                      <span className="flex items-center gap-2">
                        <BotIcon className="h-3.5 w-3.5 text-muted-foreground" />
                        {b.name} / {s.title || "Main"}
                      </span>
                      <span className="text-2xs text-subtle-foreground">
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
                className="py-1 text-2xs font-medium text-subtle-foreground [&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pb-1.5 [&_[cmdk-group-heading]]:pt-2"
              >
                {rooms.map((r) => (
                  <Command.Item
                    key={r.id}
                    onSelect={() => run(() => selectRoom(r.id))}
                    className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9 justify-between"
                  >
                    <span># {r.name}</span>
                    <span className="text-2xs text-subtle-foreground">
                      {r.bot_ids.length} bots
                    </span>
                  </Command.Item>
                ))}
              </Command.Group>
            )}

            {remoteHosts.some((rh) => rh.bots.length > 0) && (
              <Command.Group
                heading="Remote Hosts"
                className="py-1 text-2xs font-medium text-subtle-foreground [&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pb-1.5 [&_[cmdk-group-heading]]:pt-2"
              >
                {remoteHosts.flatMap((rh) => {
                  const hn = rh.host.name || rh.host.tailscale_name || "peer";
                  return rh.bots.map((rb) => (
                    <Command.Item
                      key={`${rh.host.id}-${rb.id}`}
                      onSelect={() => run(() => selectRemoteBot(hn, rb.id, rb.name))}
                      className="flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-foreground aria-selected:bg-accent cursor-pointer select-none sm:min-h-9 justify-between"
                    >
                      <span>
                        {hn}/{rb.name}
                      </span>
                      <span className="text-2xs text-subtle-foreground">
                        {rh.connected ? "live" : "offline"}
                      </span>
                    </Command.Item>
                  ));
                })}
              </Command.Group>
            )}
          </Command.List>

          <div className="hidden h-9 items-center gap-4 border-t border-border px-4 text-2xs text-subtle-foreground sm:flex">
            <span className="flex items-center gap-1.5">
              <kbd className="rounded-[4px] border border-border px-1 leading-4">↑</kbd>
              <kbd className="rounded-[4px] border border-border px-1 leading-4">↓</kbd>
              to navigate
            </span>
            <span className="flex items-center gap-1.5">
              <kbd className="rounded-[4px] border border-border px-1 leading-4">Enter</kbd>
              to run
            </span>
          </div>
        </Command>
      </DialogContent>
    </Dialog>
  );
}
