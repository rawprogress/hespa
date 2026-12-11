import React, { useEffect, useState } from "react";
import {
  AlertCircle,
  Box,
  CheckCircle2,
  Copy,
  Download,
  KeyRound,
  Loader2,
  Repeat,
  RotateCcw,
  Search,
  Target,
  Trash2,
  Undo2,
  XCircle,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/controls";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect, Textarea } from "@/components/ui/input";
import {
  copyToClipboard,
  formatDateTime,
  formatModelOption,
  modelsForEngine,
  shortEngine,
} from "@/lib/format";
import { useHespa, type RewindPreviewState } from "@/lib/store";
import { EndpointBotFields } from "@/components/EndpointBotFields";
import {
  ENDPOINT_ENGINE,
  OPENCODE_PRESET,
  botEndpoint,
  endpointCreateSpec,
  endpointKeyLabel,
  normalizeBaseUrl,
  type EngineChoice,
} from "@/lib/endpoint";
import {
  ACP_CUSTOM,
  acpConfigFromDraft,
  acpDraftFrom,
  acpPresets,
  type AcpDraft,
} from "@/lib/acp";
import type {
  AcpPresetInfo,
  EngineAvailability,
  EngineKind,
  PermissionMode,
  ReasoningEffort,
  SandboxMode,
  UpdateBotSpec,
} from "@/lib/types";

const CUSTOM_MODEL_SENTINEL = "__custom__";

function ModelSelector({
  engine,
  engines,
  value,
  onChange,
  customMode,
  onCustomModeChange,
}: {
  engine: EngineKind;
  engines: EngineAvailability[];
  value: string;
  onChange: (next: string) => void;
  customMode: boolean;
  onCustomModeChange: (custom: boolean) => void;
}) {
  const models = modelsForEngine(engines, engine);
  const trimmed = value.trim();
  const isKnownModel = trimmed !== "" && models.some((m) => m.id === trimmed);
  const isCustom = customMode || (trimmed !== "" && !isKnownModel);
  const selectValue = isCustom ? CUSTOM_MODEL_SENTINEL : trimmed;

  return (
    <div className="space-y-1.5">
      <NativeSelect
        value={selectValue}
        onChange={(e) => {
          const next = e.target.value;
          if (next === CUSTOM_MODEL_SENTINEL) {
            onCustomModeChange(true);
          } else {
            onCustomModeChange(false);
            onChange(next);
          }
        }}
      >
        <option value="">default (engine default)</option>
        {models.map((m) => (
          <option key={m.id} value={m.id}>
            {formatModelOption(m, true)}
          </option>
        ))}
        <option value={CUSTOM_MODEL_SENTINEL}>Custom model ID…</option>
      </NativeSelect>
      {isCustom && (
        <Input
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder="Enter custom model ID…"
          className="font-mono text-xs"
        />
      )}
    </div>
  );
}

/** Agent selector for `acp` bots: a detected preset or a custom command line plus env vars. */
function AcpAgentEditor({
  presets,
  draft,
  onChange,
}: {
  presets: AcpPresetInfo[];
  draft: AcpDraft;
  onChange: (next: AcpDraft) => void;
}) {
  const selected = presets.find((p) => p.name === draft.choice);
  const knownChoice = draft.choice === ACP_CUSTOM || Boolean(selected);
  return (
    <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3">
      <div className="space-y-1">
        <label className="text-xs font-medium">ACP Agent</label>
        <NativeSelect
          value={draft.choice}
          onChange={(e) => onChange({ ...draft, choice: e.target.value })}
        >
          {!knownChoice && <option value={draft.choice}>{draft.choice} (unknown preset)</option>}
          {presets.map((p) => (
            <option key={p.name} value={p.name} disabled={!p.available && p.name !== draft.choice}>
              {p.display_name} · {p.available ? "found" : "not found"}
            </option>
          ))}
          <option value={ACP_CUSTOM}>Custom command…</option>
        </NativeSelect>
      </div>
      {draft.choice === ACP_CUSTOM ? (
        <div className="space-y-1">
          <label className="text-xs font-medium">Command</label>
          <Input
            value={draft.commandLine}
            onChange={(e) => onChange({ ...draft, commandLine: e.target.value })}
            placeholder="opencode acp"
            className="font-mono text-xs"
          />
        </div>
      ) : selected ? (
        <p className="font-mono text-[11px] text-muted-foreground">
          {selected.available
            ? `${[selected.command, ...selected.args].join(" ")}${selected.version ? ` · ${selected.version}` : ""}`
            : `\`${selected.command}\` not found on PATH`}
        </p>
      ) : null}
      <div className="space-y-1">
        <label className="text-xs font-medium">Environment (optional)</label>
        <Textarea
          rows={2}
          value={draft.envText}
          onChange={(e) => onChange({ ...draft, envText: e.target.value })}
          placeholder="KEY=VALUE, one per line (no secrets)"
          className="font-mono text-xs"
        />
      </div>
    </div>
  );
}

function EngineStatusNote({
  engine,
  engines,
}: {
  engine: EngineKind;
  engines: EngineAvailability[];
}) {
  const info = engines.find((e) => e.engine === engine);
  if (!info || engine === "acp") return null;
  if (info.available && info.logged_in) {
    const modelCount = info.models?.length ?? 0;
    const details: string[] = [];
    if (info.version) details.push(info.version);
    if (modelCount > 0) {
      details.push(`${modelCount} ${modelCount === 1 ? "model" : "models"}`);
    }
    const detailSuffix = details.length > 0 ? ` (${details.join(" · ")})` : "";
    return (
      <div className="flex items-center gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1.5 text-xs text-emerald-500">
        <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">
          {shortEngine(engine)} CLI ready{detailSuffix}
        </span>
      </div>
    );
  }
  if (info.available) {
    return (
      <div className="flex items-center gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-600 dark:text-amber-400">
        <AlertCircle className="h-3.5 w-3.5 shrink-0" />
        <span>
          {shortEngine(engine)} CLI detected{info.version ? ` (${info.version})` : ""}, but sign-in
          credentials were not detected yet.
        </span>
      </div>
    );
  }
  return (
    <div className="flex items-center gap-2 rounded-lg border border-destructive/35 bg-destructive/10 px-2.5 py-1.5 text-xs text-destructive">
      <XCircle className="h-3.5 w-3.5 shrink-0" />
      <span>
        {shortEngine(engine)} CLI not found on PATH. Install it or run{" "}
        <code className="font-mono">hespa doctor</code>.
      </span>
    </div>
  );
}


/** Edit Bot choice for `Bot.isolated_profile` (Antigravity only). */
type ProfileChoice = "default" | "isolated" | "shared";

function profileChoiceFrom(setting: boolean | null | undefined): ProfileChoice {
  if (setting === true) return "isolated";
  if (setting === false) return "shared";
  return "default";
}

function profileSettingFrom(choice: ProfileChoice): boolean | null {
  if (choice === "isolated") return true;
  if (choice === "shared") return false;
  return null;
}

export function WorkspaceModals() {
  const {
    bots,
    engines,
    sessionsByBot,
    activeBotId,
    activeSessionId,
    createBotOpen,
    setCreateBotOpen,
    editingBot,
    setEditingBot,
    deleteBot,
    createThreadModal,
    closeThreadModal,
    createRoomOpen,
    setCreateRoomOpen,
    addHostOpen,
    setAddHostOpen,
    editingHost,
    setEditingHost,
    hostAuthByHost,
    setHostAuth,
    addHostWithAuth,
    botSandboxes,
    setBotSandbox,
    searchOpen,
    setSearchOpen,
    searchQuery,
    searchHits,
    searchLoading,
    runHistorySearch,
    goalModalOpen,
    setGoalModalOpen,
    loopModalOpen,
    setLoopModalOpen,
    worktreeResult,
    setWorktreeResult,
    rewindOpen,
    setRewindOpen,
    checkpoints,
    checkpointsLoading,
    rewindPreview,
    previewRewind,
    cancelRewindPreview,
    confirmRewind,
    undoRewind,
    lightbox,
    setLightbox,
    confirmDialog,
    confirmAction,
    closeConfirmDialog,
    jumpToSeq,
    sendFrame,
    showToast,
    createBotWithKey,
    setBotApiKey,
  } = useHespa();

  // New Bot form
  const [botName, setBotName] = useState("");
  const [botEngine, setBotEngine] = useState<EngineChoice>("claude_code");
  const [botBaseUrl, setBotBaseUrl] = useState("");
  const [botKey, setBotKey] = useState("");
  const [botWorkspace, setBotWorkspace] = useState("");
  const [botPerms, setBotPerms] = useState<PermissionMode>("bypassPermissions");
  const [botEffort, setBotEffort] = useState<ReasoningEffort>("default");
  const [botModel, setBotModel] = useState("");
  const [botModelCustom, setBotModelCustom] = useState(false);
  const [botPersona, setBotPersona] = useState("");
  const presets = acpPresets(engines);
  const [botAcp, setBotAcp] = useState<AcpDraft>(() => acpDraftFrom(null, presets));

  // Edit Bot form
  const [editEngine, setEditEngine] = useState<EngineChoice>("claude_code");
  const [editBaseUrl, setEditBaseUrl] = useState("");
  const [editApiKey, setEditApiKey] = useState("");
  const [editClearKey, setEditClearKey] = useState(false);
  const [editModel, setEditModel] = useState("");
  const [editModelCustom, setEditModelCustom] = useState(false);
  const [editEffort, setEditEffort] = useState<ReasoningEffort>("default");
  const [editPerms, setEditPerms] = useState<PermissionMode>("bypassPermissions");
  const [editPersona, setEditPersona] = useState("");
  const [editAcp, setEditAcp] = useState<AcpDraft>(() => acpDraftFrom(null, presets));
  const [editSandboxMode, setEditSandboxMode] = useState<SandboxMode>("off");
  const [editSandboxImage, setEditSandboxImage] = useState("");
  const [editSandboxNetworkNone, setEditSandboxNetworkNone] = useState(false);
  const [editProfile, setEditProfile] = useState<ProfileChoice>("default");

  // Thread / Fork form
  const [threadBotId, setThreadBotId] = useState("");
  const [threadTitle, setThreadTitle] = useState("");
  const [threadWorktree, setThreadWorktree] = useState(false);

  // Room form
  const [roomName, setRoomName] = useState("");
  const [roomBots, setRoomBots] = useState<string[]>([]);

  // Host form
  const [hostName, setHostName] = useState("");
  const [hostTailscale, setHostTailscale] = useState("");
  const [hostUrl, setHostUrl] = useState("");
  const [hostAuthEnv, setHostAuthEnv] = useState("");
  const [editHostAuthEnv, setEditHostAuthEnv] = useState("");

  // Search History form
  const [historyQuery, setHistoryQuery] = useState("");
  const [historyBotFilter, setHistoryBotFilter] = useState("");

  // Structured /goal form
  const [goalObjective, setGoalObjective] = useState("");
  const [goalGates, setGoalGates] = useState("");
  const [goalMaxTurns, setGoalMaxTurns] = useState("20");
  const [goalVerification, setGoalVerification] = useState("");
  const [goalConstraints, setGoalConstraints] = useState("");
  const [goalStopWhen, setGoalStopWhen] = useState("");

  // Structured /loop form
  const [loopPrompt, setLoopPrompt] = useState("");
  const [loopIntervalSecs, setLoopIntervalSecs] = useState("");
  const [loopMaxTicks, setLoopMaxTicks] = useState("50");

  useEffect(() => {
    if (createThreadModal.open) {
      setThreadBotId(activeBotId || bots[0]?.id || "");
      setThreadWorktree(createThreadModal.worktree);
      setThreadTitle("");
    }
  }, [createThreadModal, activeBotId, bots]);

  useEffect(() => {
    if (editingBot) {
      const endpoint = botEndpoint(editingBot);
      setEditEngine(endpoint ? ENDPOINT_ENGINE : editingBot.engine);
      setEditBaseUrl(endpoint?.baseUrl || "");
      setEditApiKey("");
      setEditClearKey(false);
      setEditModel(editingBot.model || "");
      setEditModelCustom(false);
      setEditEffort(editingBot.effort || "default");
      setEditPerms(editingBot.permissions || "bypassPermissions");
      setEditPersona(editingBot.persona || "");
      setEditAcp(acpDraftFrom(editingBot.acp, presets));
      const sb = botSandboxes[editingBot.id];
      setEditSandboxMode(sb?.mode || "off");
      setEditSandboxImage(sb?.image || "");
      setEditSandboxNetworkNone(Boolean(sb?.network_none));
      setEditProfile(profileChoiceFrom(editingBot.isolated_profile));
    }
    // The ACP draft is seeded only when a bot is opened (preset detection may refresh later).
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `presets` left out on purpose
  }, [editingBot, botSandboxes]);

  useEffect(() => {
    if (editingHost) {
      setEditHostAuthEnv(hostAuthByHost[editingHost.id] || "");
    }
  }, [editingHost, hostAuthByHost]);

  useEffect(() => {
    if (searchOpen && searchQuery && !historyQuery) {
      setHistoryQuery(searchQuery);
    }
  }, [searchOpen, searchQuery, historyQuery]);

  const handleNewBotEngineChange = (nextEngine: EngineChoice) => {
    setBotEngine(nextEngine);
    if (nextEngine === ENDPOINT_ENGINE) return;
    // Seed the agent choice from detected presets unless the user already picked one.
    const untouched =
      botAcp.choice === ACP_CUSTOM
        ? !botAcp.commandLine.trim()
        : !presets.some((p) => p.name === botAcp.choice);
    if (nextEngine === "acp" && untouched && !botAcp.envText.trim()) {
      setBotAcp(acpDraftFrom(null, presets));
    }
    const trimmed = botModel.trim();
    if (trimmed && !modelsForEngine(engines, nextEngine).some((m) => m.id === trimmed)) {
      setBotModel("");
      setBotModelCustom(false);
    }
  };

  const handleEditEngineChange = (nextEngine: EngineChoice) => {
    setEditEngine(nextEngine);
    if (nextEngine === ENDPOINT_ENGINE) return;
    const trimmed = editModel.trim();
    if (trimmed && !modelsForEngine(engines, nextEngine).some((m) => m.id === trimmed)) {
      setEditModel("");
      setEditModelCustom(false);
    }
  };

  const handleCreateBot = (e: React.FormEvent) => {
    e.preventDefault();
    if (!botName.trim() || !botWorkspace.trim()) return;
    if (botEngine === ENDPOINT_ENGINE) {
      const url = normalizeBaseUrl(botBaseUrl);
      if ("error" in url) {
        showToast(url.error, false);
        return;
      }
      const spec = endpointCreateSpec({
        name: botName.trim(),
        workspacePath: botWorkspace.trim(),
        baseUrl: url.url,
        model: botModel,
        permissions: botPerms,
        persona: botPersona.trim(),
      });
      if (!createBotWithKey(spec, botKey)) return;
      setBotName("");
      setBotWorkspace("");
      setBotModel("");
      setBotPersona("");
      setBotKey("");
      setCreateBotOpen(false);
      return;
    }
    let acp = null;
    if (botEngine === "acp") {
      const built = acpConfigFromDraft(botAcp);
      if (built.error) {
        showToast(built.error, false);
        return;
      }
      acp = built.config;
    }
    sendFrame({
      type: "create_bot",
      spec: {
        ...(acp ? { acp } : {}),
        name: botName.trim(),
        engine: botEngine,
        workspace_path: botWorkspace.trim(),
        permissions: botPerms,
        effort: botEffort,
        model: botModel.trim() || null,
        persona: botPersona.trim(),
      },
    });
    setBotName("");
    setBotWorkspace("");
    setBotModel("");
    setBotModelCustom(false);
    setBotPersona("");
    setBotAcp(acpDraftFrom(null, presets));
    setCreateBotOpen(false);
  };

  const handleEditBot = (e: React.FormEvent) => {
    e.preventDefault();
    if (!editingBot) return;
    const prevEndpoint = botEndpoint(editingBot);
    const spec: UpdateBotSpec = {
      engine: editEngine === ENDPOINT_ENGINE ? "acp" : editEngine,
      effort: editEffort,
      permissions: editPerms,
      persona: editPersona.trim(),
    };
    let keyChange: string | null = null;
    if (editEngine === ENDPOINT_ENGINE) {
      const url = normalizeBaseUrl(editBaseUrl);
      if ("error" in url) {
        showToast(url.error, false);
        return;
      }
      if (!prevEndpoint) spec.acp = { preset: OPENCODE_PRESET };
      spec.auth_mode = {
        kind: "custom_endpoint",
        base_url: url.url,
        api_key_env: prevEndpoint?.apiKeyEnv || "",
      };
      if (editApiKey.trim()) keyChange = editApiKey.trim();
      else if (editClearKey) keyChange = "";
    } else if (prevEndpoint) {
      // Leaving the endpoint: the new engine signs in with its own subscription login.
      spec.auth_mode = { kind: "subscription" };
    }
    if (editEngine === "acp") {
      const built = acpConfigFromDraft(editAcp);
      if (built.error) {
        showToast(built.error, false);
        return;
      }
      spec.acp = built.config;
    }
    const trimmedModel = editModel.trim();
    if (trimmedModel !== (editingBot.model || "")) {
      spec.model = trimmedModel || null;
    }
    // `null` follows `[engine.antigravity] isolated_profile` again.
    if (
      editEngine === "antigravity" &&
      editProfile !== profileChoiceFrom(editingBot.isolated_profile)
    ) {
      spec.isolated_profile = profileSettingFrom(editProfile);
    }
    const curSb = botSandboxes[editingBot.id];
    const curMode: SandboxMode = curSb?.mode || "off";
    const curImage = curSb?.image || "";
    const curNetNone = Boolean(curSb?.network_none);
    const nextImage = editSandboxImage.trim();
    const sandboxChanged =
      editSandboxMode !== curMode ||
      nextImage !== curImage ||
      editSandboxNetworkNone !== curNetNone;

    if (sendFrame({ type: "update_bot", bot_id: editingBot.id, spec })) {
      if (keyChange !== null) setBotApiKey(editingBot.id, keyChange);
      if (sandboxChanged) {
        setBotSandbox(
          editingBot.id,
          editSandboxMode,
          nextImage || null,
          editSandboxMode === "off" ? false : editSandboxNetworkNone
        );
      } else {
        showToast(`Updated bot ${editingBot.name}`, true);
      }
      setEditingBot(null);
    }
  };

  const handleCreateThread = (e: React.FormEvent) => {
    e.preventDefault();
    if (!threadTitle.trim()) return;
    if (createThreadModal.mode === "fork") {
      if (!activeSessionId) return;
      sendFrame({
        type: "fork_session",
        session_id: activeSessionId,
        title: threadTitle.trim(),
      });
    } else {
      const bid = threadBotId || activeBotId || bots[0]?.id;
      if (!bid) return;
      sendFrame({
        type: "create_thread",
        bot_id: bid,
        title: threadTitle.trim(),
        worktree: threadWorktree,
      });
    }
    closeThreadModal();
  };

  const handleCreateRoom = (e: React.FormEvent) => {
    e.preventDefault();
    if (!roomName.trim() || roomBots.length === 0) return;
    sendFrame({ type: "create_room", name: roomName.trim(), bot_ids: roomBots });
    setRoomName("");
    setRoomBots([]);
    setCreateRoomOpen(false);
  };

  const handleAddHost = (e: React.FormEvent) => {
    e.preventDefault();
    if (!hostName.trim() || !hostUrl.trim()) return;
    addHostWithAuth({
      name: hostName.trim(),
      wsUrl: hostUrl.trim(),
      tailscaleName: hostTailscale.trim() || null,
      authTokenEnv: hostAuthEnv.trim() || null,
    });
    setHostName("");
    setHostTailscale("");
    setHostUrl("");
    setHostAuthEnv("");
    setAddHostOpen(false);
  };

  const handleEditHostAuth = (e: React.FormEvent) => {
    e.preventDefault();
    if (!editingHost) return;
    if (setHostAuth(editingHost.id, editHostAuthEnv.trim() || null)) {
      setEditingHost(null);
    }
  };

  const handleHistorySearch = (e: React.FormEvent) => {
    e.preventDefault();
    runHistorySearch(historyQuery, historyBotFilter || null);
  };

  const handleSetGoal = (e: React.FormEvent) => {
    e.preventDefault();
    if (!activeSessionId) {
      showToast("Select a local session first", false);
      return;
    }
    if (!goalObjective.trim()) return;
    const gates = goalGates
      .split("\n")
      .map((s) => s.trim())
      .filter(Boolean);
    const maxTurns = Math.max(1, Number(goalMaxTurns) || 20);
    const ok = sendFrame({
      type: "set_goal",
      session_id: activeSessionId,
      objective: goalObjective.trim(),
      contract: {
        verification: goalVerification.trim() || null,
        constraints: goalConstraints.trim() || null,
        stop_when: goalStopWhen.trim() || null,
      },
      subgoals: [],
      quality_gates: gates,
      max_turns: maxTurns,
    });
    if (ok) {
      setGoalObjective("");
      setGoalGates("");
      setGoalVerification("");
      setGoalConstraints("");
      setGoalStopWhen("");
      setGoalModalOpen(false);
      showToast("Autonomous /goal started", true);
    }
  };

  const handleSetLoop = (e: React.FormEvent) => {
    e.preventDefault();
    if (!activeSessionId) {
      showToast("Select a local session first", false);
      return;
    }
    if (!loopPrompt.trim()) return;
    const interval = loopIntervalSecs.trim()
      ? Math.max(5, Number(loopIntervalSecs.trim()) || 60)
      : null;
    const maxTicks = Math.max(0, Number(loopMaxTicks) || 0);
    const ok = sendFrame({
      type: "set_loop",
      session_id: activeSessionId,
      prompt: loopPrompt.trim(),
      interval_secs: interval,
      max_ticks: maxTicks,
    });
    if (ok) {
      setLoopPrompt("");
      setLoopIntervalSecs("");
      setLoopModalOpen(false);
      showToast("Recurring /loop started", true);
    }
  };

  const geminiAvailable = engines.some((e) => e.engine === "gemini" && e.available);

  const lookupSessionTitle = (botId: string, sessionId: string) => {
    const sess = (sessionsByBot[botId] || []).find((s) => s.id === sessionId);
    return sess?.title || (sess?.kind === "main" ? "Main" : "Session");
  };

  return (
    <>
      {/* New Bot */}
      <Dialog open={createBotOpen} onOpenChange={setCreateBotOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New Bot</DialogTitle>
            <DialogDescription>
              Each bot maps to a normal workspace folder that works directly with its official CLI.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleCreateBot} className="space-y-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium">Name</label>
                <Input
                  required
                  value={botName}
                  onChange={(e) => setBotName(e.target.value)}
                  placeholder="backend"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Engine</label>
                <NativeSelect
                  value={botEngine}
                  onChange={(e) => handleNewBotEngineChange(e.target.value as EngineChoice)}
                >
                  <option value="claude_code">Claude Code</option>
                  <option value="codex">Codex CLI</option>
                  {geminiAvailable && <option value="gemini">Gemini CLI</option>}
                  <option value="antigravity">Antigravity CLI</option>
                  <option value="acp">ACP agent</option>
                  <option value={ENDPOINT_ENGINE}>OpenAI-compatible endpoint</option>
                </NativeSelect>
              </div>
            </div>
            {botEngine === ENDPOINT_ENGINE ? (
              <EndpointBotFields
                baseUrl={botBaseUrl}
                onBaseUrl={setBotBaseUrl}
                apiKey={botKey}
                onApiKey={setBotKey}
                model={botModel}
                onModel={setBotModel}
              />
            ) : (
              <EngineStatusNote engine={botEngine} engines={engines} />
            )}
            {botEngine === "acp" && (
              <AcpAgentEditor presets={presets} draft={botAcp} onChange={setBotAcp} />
            )}
            <div className="space-y-1">
              <label className="text-xs font-medium">Workspace Path</label>
              <Input
                required
                value={botWorkspace}
                onChange={(e) => setBotWorkspace(e.target.value)}
                className="font-mono"
                placeholder="/path/to/repo"
              />
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium">Permissions</label>
                <NativeSelect
                  value={botPerms}
                  onChange={(e) => setBotPerms(e.target.value as PermissionMode)}
                >
                  <option value="bypassPermissions">Bypass</option>
                  <option value="acceptEdits">Accept Edits</option>
                  <option value="plan">Plan</option>
                  <option value="manual">Manual</option>
                  <option value="dontAsk">Don't Ask</option>
                  <option value="auto">Auto (Claude Code)</option>
                </NativeSelect>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Reasoning Effort</label>
                <NativeSelect
                  value={botEffort}
                  onChange={(e) => setBotEffort(e.target.value as ReasoningEffort)}
                >
                  <option value="default">Default</option>
                  <option value="low">Low</option>
                  <option value="medium">Medium</option>
                  <option value="high">High</option>
                  <option value="xhigh">XHigh</option>
                  <option value="max">Max</option>
                </NativeSelect>
              </div>
            </div>
            {botEngine !== ENDPOINT_ENGINE && (
              <div className="space-y-1">
                <label className="text-xs font-medium">Model (optional)</label>
                <ModelSelector
                  engine={botEngine}
                  engines={engines}
                  value={botModel}
                  onChange={setBotModel}
                  customMode={botModelCustom}
                  onCustomModeChange={setBotModelCustom}
                />
              </div>
            )}
            <div className="space-y-1">
              <label className="text-xs font-medium">Persona (optional)</label>
              <Textarea
                rows={2}
                value={botPersona}
                onChange={(e) => setBotPersona(e.target.value)}
                placeholder="Role or project notes"
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateBotOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                Create Bot
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Edit Bot */}
      <Dialog open={Boolean(editingBot)} onOpenChange={(o) => !o && setEditingBot(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Edit Bot · {editingBot?.name}</DialogTitle>
            <DialogDescription className="font-mono text-[11px] break-all">
              {editingBot?.workspace_path}
            </DialogDescription>
          </DialogHeader>
          {editingBot && (
            <form onSubmit={handleEditBot} className="space-y-3">
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div className="space-y-1">
                  <label className="text-xs font-medium">Engine</label>
                  <NativeSelect
                    value={editEngine}
                    onChange={(e) => handleEditEngineChange(e.target.value as EngineChoice)}
                  >
                    <option value="claude_code">Claude Code</option>
                    <option value="codex">Codex CLI</option>
                    {(geminiAvailable || editingBot.engine === "gemini") && (
                      <option value="gemini">Gemini CLI</option>
                    )}
                    <option value="antigravity">Antigravity CLI</option>
                    <option value="acp">ACP agent</option>
                    <option value={ENDPOINT_ENGINE}>OpenAI-compatible endpoint</option>
                  </NativeSelect>
                </div>
                {editEngine !== ENDPOINT_ENGINE && (
                  <div className="space-y-1">
                    <label className="text-xs font-medium">Model</label>
                    <ModelSelector
                      engine={editEngine}
                      engines={engines}
                      value={editModel}
                      onChange={setEditModel}
                      customMode={editModelCustom}
                      onCustomModeChange={setEditModelCustom}
                    />
                  </div>
                )}
              </div>
              {editEngine === ENDPOINT_ENGINE ? (
                <EndpointBotFields
                  baseUrl={editBaseUrl}
                  onBaseUrl={setEditBaseUrl}
                  apiKey={editApiKey}
                  onApiKey={setEditApiKey}
                  model={editModel}
                  onModel={setEditModel}
                  botId={botEndpoint(editingBot) ? editingBot.id : null}
                  keyLabel={
                    botEndpoint(editingBot)
                      ? endpointKeyLabel(botEndpoint(editingBot)?.apiKeyEnv || "")
                      : null
                  }
                  clearKey={editClearKey}
                  onClearKey={setEditClearKey}
                />
              ) : (
                <EngineStatusNote engine={editEngine} engines={engines} />
              )}
              {editEngine === "acp" && (
                <AcpAgentEditor presets={presets} draft={editAcp} onChange={setEditAcp} />
              )}
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div className="space-y-1">
                  <label className="text-xs font-medium">Permissions</label>
                  <NativeSelect
                    value={editPerms}
                    onChange={(e) => setEditPerms(e.target.value as PermissionMode)}
                  >
                    <option value="bypassPermissions">Bypass</option>
                    <option value="acceptEdits">Accept Edits</option>
                    <option value="plan">Plan</option>
                    <option value="manual">Manual</option>
                    <option value="dontAsk">Don't Ask</option>
                  <option value="auto">Auto (Claude Code)</option>
                  </NativeSelect>
                </div>
                <div className="space-y-1">
                  <label className="text-xs font-medium">Reasoning Effort</label>
                  <NativeSelect
                    value={editEffort}
                    onChange={(e) => setEditEffort(e.target.value as ReasoningEffort)}
                  >
                    <option value="default">Default</option>
                    <option value="low">Low</option>
                    <option value="medium">Medium</option>
                    <option value="high">High</option>
                    <option value="xhigh">XHigh</option>
                    <option value="max">Max</option>
                  </NativeSelect>
                </div>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Persona</label>
                <Textarea
                  rows={3}
                  value={editPersona}
                  onChange={(e) => setEditPersona(e.target.value)}
                  placeholder="Role, architectural guidelines, or project context…"
                />
              </div>
              {editEngine === "antigravity" && (
                <div className="space-y-1">
                  <label className="text-xs font-medium">Antigravity Profile</label>
                  <NativeSelect
                    value={editProfile}
                    onChange={(e) => setEditProfile(e.target.value as ProfileChoice)}
                  >
                    <option value="default">Default (config)</option>
                    <option value="isolated">Isolated (Hespa profile for this bot)</option>
                    <option value="shared">Shared (your Antigravity profile)</option>
                  </NativeSelect>
                  <p className="text-[11px] text-muted-foreground">
                    Isolated runs <code className="font-mono">agy acp</code> without your global
                    skills, commands and MCP servers. Sign-in is shared. Default follows{" "}
                    <code className="font-mono">[engine.antigravity] isolated_profile</code>.
                  </p>
                </div>
              )}
              {/* Bot Container Sandbox */}
              <div className="rounded-lg border border-border bg-muted/25 p-3 space-y-2.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                    <Box className="h-3.5 w-3.5 text-muted-foreground" />
                    Container Sandbox
                  </span>
                  {editSandboxMode !== "off" && (
                    <Badge variant="secondary" className="text-[10px]">
                      {editSandboxMode}
                      {editSandboxNetworkNone ? " · net:off" : ""}
                    </Badge>
                  )}
                </div>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="space-y-1">
                    <label className="text-[11px] font-medium text-muted-foreground">
                      Sandbox Backend
                    </label>
                    <NativeSelect
                      value={editSandboxMode}
                      onChange={(e) => setEditSandboxMode(e.target.value as SandboxMode)}
                    >
                      <option value="off">Off (Host)</option>
                      <option value="docker">Docker</option>
                      <option value="podman">Podman</option>
                    </NativeSelect>
                  </div>
                  <div className="space-y-1">
                    <label className="text-[11px] font-medium text-muted-foreground">
                      Container Image (optional)
                    </label>
                    <Input
                      value={editSandboxImage}
                      onChange={(e) => setEditSandboxImage(e.target.value)}
                      disabled={editSandboxMode === "off"}
                      className="font-mono text-xs"
                      placeholder="ubuntu:24.04"
                    />
                  </div>
                </div>
                <div className="flex items-center justify-between gap-3 pt-0.5">
                  <div className="space-y-0.5">
                    <div className="text-xs font-medium text-foreground">
                      Disable Network (<code className="font-mono text-[11px]">--network none</code>)
                    </div>
                    <div className="text-[11px] text-muted-foreground">
                      Block outbound container networking during sandboxed turns (fail-closed).
                    </div>
                  </div>
                  <Switch
                    checked={editSandboxMode !== "off" && editSandboxNetworkNone}
                    disabled={editSandboxMode === "off"}
                    onCheckedChange={setEditSandboxNetworkNone}
                    aria-label="Disable container network"
                  />
                </div>
              </div>
              <DialogFooter className="flex-row items-center justify-between sm:justify-between">
                <Button
                  type="button"
                  variant="destructive"
                  size="sm"
                  onClick={() => {
                    const target = editingBot;
                    confirmAction({
                      title: `Delete Bot "${target.name}"`,
                      description: `Delete bot "${target.name}" and its session records? Workspace files on disk are kept.`,
                      confirmLabel: "Delete Bot",
                      destructive: true,
                      onConfirm: () => {
                        deleteBot(target.id);
                        setEditingBot(null);
                      },
                    });
                  }}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  Delete Bot
                </Button>
                <div className="flex items-center gap-2">
                  <Button type="button" variant="outline" onClick={() => setEditingBot(null)}>
                    Cancel
                  </Button>
                  <Button type="submit" variant="default">
                    Save Changes
                  </Button>
                </div>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>

      {/* Full-Text Transcript Search Modal */}
      <Dialog open={searchOpen} onOpenChange={setSearchOpen}>
        <DialogContent className="max-w-2xl">
          <DialogHeader>
            <DialogTitle>Search Transcript History</DialogTitle>
            <DialogDescription>
              Full-text SQLite search across all local bot conversations.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleHistorySearch} className="flex flex-wrap items-center gap-2">
            <div className="relative min-w-[200px] flex-1">
              <Search className="pointer-events-none absolute left-2.5 top-2.5 h-3.5 w-3.5 text-muted-foreground" />
              <Input
                autoFocus
                value={historyQuery}
                onChange={(e) => setHistoryQuery(e.target.value)}
                placeholder="Search messages, tool outputs, errors…"
                className="pl-8"
              />
            </div>
            <NativeSelect
              value={historyBotFilter}
              onChange={(e) => setHistoryBotFilter(e.target.value)}
              className="w-36"
            >
              <option value="">All bots</option>
              {bots.map((b) => (
                <option key={b.id} value={b.id}>
                  {b.name}
                </option>
              ))}
            </NativeSelect>
            <Button type="submit" variant="default" size="sm" disabled={!historyQuery.trim() || searchLoading}>
              {searchLoading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Search className="h-3.5 w-3.5" />}
              Search
            </Button>
          </form>

          <div className="max-h-[52vh] space-y-2 overflow-y-auto pt-1">
            {searchLoading ? (
              <div className="flex items-center justify-center gap-2 py-10 text-xs text-muted-foreground">
                <Loader2 className="h-4 w-4 animate-spin" />
                Searching transcripts…
              </div>
            ) : searchHits.length === 0 ? (
              <div className="py-10 text-center text-xs text-muted-foreground">
                {searchQuery
                  ? `No transcript matches found for "${searchQuery}".`
                  : "Enter keywords to search across all session transcripts."}
              </div>
            ) : (
              searchHits.map((hit, idx) => {
                const botName = bots.find((b) => b.id === hit.bot_id)?.name || "bot";
                const sessTitle = lookupSessionTitle(hit.bot_id, hit.session_id);
                return (
                  <button
                    key={`${hit.session_id}-${hit.seq}-${idx}`}
                    type="button"
                    onClick={() => {
                      setSearchOpen(false);
                      jumpToSeq(hit.bot_id, hit.session_id, hit.seq);
                    }}
                    className="flex w-full flex-col gap-1 rounded-lg border border-border bg-card p-3 text-left transition-colors hover:border-ring/50 hover:bg-accent/40 cursor-pointer"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                        <Badge variant="outline">{botName}</Badge>
                        <span>{sessTitle}</span>
                        <span className="font-mono text-[10.5px] text-muted-foreground">
                          #{hit.seq}
                        </span>
                      </div>
                      <span className="font-mono text-[10.5px] text-muted-foreground tabular-nums">
                        {formatDateTime(hit.ts)}
                      </span>
                    </div>
                    <p className="line-clamp-3 font-mono text-[11.5px] text-muted-foreground whitespace-pre-wrap">
                      {hit.snippet}
                    </p>
                  </button>
                );
              })
            )}
          </div>

          <DialogFooter>
            <Button variant="outline" onClick={() => setSearchOpen(false)}>
              Close
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Structured /goal Modal */}
      <Dialog open={goalModalOpen} onOpenChange={setGoalModalOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2">
              <Target className="h-4 w-4 text-sky-400" />
              Configure Autonomous Goal (/goal)
            </DialogTitle>
            <DialogDescription>
              Run a Ralph-loop goal with shell quality gates and explicit stop criteria.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleSetGoal} className="space-y-3">
            <div className="space-y-1">
              <label className="text-xs font-medium">Objective</label>
              <Textarea
                required
                rows={2}
                value={goalObjective}
                onChange={(e) => setGoalObjective(e.target.value)}
                placeholder="Implement retry backoff and achieve 100% passing unit tests"
              />
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-[1fr_110px]">
              <div className="space-y-1">
                <label className="text-xs font-medium">
                  Shell Quality Gates (one command per line, optional)
                </label>
                <Textarea
                  rows={2}
                  value={goalGates}
                  onChange={(e) => setGoalGates(e.target.value)}
                  className="font-mono text-xs"
                  placeholder={"cargo clippy --all-targets -- -D warnings\ncargo test"}
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Max Turns</label>
                <Input
                  type="number"
                  min={1}
                  max={200}
                  value={goalMaxTurns}
                  onChange={(e) => setGoalMaxTurns(e.target.value)}
                  className="font-mono"
                />
              </div>
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium">Verification (optional)</label>
                <Input
                  value={goalVerification}
                  onChange={(e) => setGoalVerification(e.target.value)}
                  placeholder="All integration tests pass"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Constraints (optional)</label>
                <Input
                  value={goalConstraints}
                  onChange={(e) => setGoalConstraints(e.target.value)}
                  placeholder="No new dependencies"
                />
              </div>
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">Stop When (optional)</label>
              <Input
                value={goalStopWhen}
                onChange={(e) => setGoalStopWhen(e.target.value)}
                placeholder="CI checks pass with clean git diff"
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setGoalModalOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default" disabled={!activeSessionId}>
                Start Goal
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Structured /loop Modal */}
      <Dialog open={loopModalOpen} onOpenChange={setLoopModalOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2">
              <Repeat className="h-4 w-4 text-sky-400" />
              Configure Recurring Loop (/loop)
            </DialogTitle>
            <DialogDescription>
              Re-run a prompt on a schedule or adaptive interval inside the active session.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleSetLoop} className="space-y-3">
            <div className="space-y-1">
              <label className="text-xs font-medium">Prompt</label>
              <Textarea
                required
                rows={3}
                value={loopPrompt}
                onChange={(e) => setLoopPrompt(e.target.value)}
                placeholder="Check CI status and fix any newly failing tests."
              />
            </div>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <label className="text-xs font-medium">Interval (seconds, optional)</label>
                <Input
                  type="number"
                  min={5}
                  value={loopIntervalSecs}
                  onChange={(e) => setLoopIntervalSecs(e.target.value)}
                  className="font-mono"
                  placeholder="adaptive"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Max Ticks (0 = ∞)</label>
                <Input
                  type="number"
                  min={0}
                  max={500}
                  value={loopMaxTicks}
                  onChange={(e) => setLoopMaxTicks(e.target.value)}
                  className="font-mono"
                />
              </div>
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setLoopModalOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default" disabled={!activeSessionId}>
                Start Loop
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* New Thread / Worktree / Fork */}
      <Dialog open={createThreadModal.open} onOpenChange={(o) => !o && closeThreadModal()}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              {createThreadModal.mode === "fork"
                ? "Fork Session"
                : createThreadModal.worktree
                  ? "New Git Worktree Thread"
                  : "New Sub-Thread"}
            </DialogTitle>
          </DialogHeader>
          <form onSubmit={handleCreateThread} className="space-y-3">
            {createThreadModal.mode === "thread" && (
              <div className="space-y-1">
                <label className="text-xs font-medium">Bot</label>
                <NativeSelect value={threadBotId} onChange={(e) => setThreadBotId(e.target.value)}>
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </NativeSelect>
              </div>
            )}
            <div className="space-y-1">
              <label className="text-xs font-medium">Title</label>
              <Input
                required
                value={threadTitle}
                onChange={(e) => setThreadTitle(e.target.value)}
                placeholder="fix-auth-race"
              />
            </div>
            {createThreadModal.mode === "thread" && (
              <label className="flex items-center gap-2 text-xs text-foreground cursor-pointer">
                <input
                  type="checkbox"
                  checked={threadWorktree}
                  onChange={(e) => setThreadWorktree(e.target.checked)}
                />
                <span>Isolate in a dedicated Git worktree</span>
              </label>
            )}
            <DialogFooter>
              <Button type="button" variant="outline" onClick={closeThreadModal}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                {createThreadModal.mode === "fork" ? "Fork" : "Create"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* New War-Room */}
      <Dialog open={createRoomOpen} onOpenChange={setCreateRoomOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New War-Room</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleCreateRoom} className="space-y-3">
            <div className="space-y-1">
              <label className="text-xs font-medium">Room Name</label>
              <Input
                required
                value={roomName}
                onChange={(e) => setRoomName(e.target.value)}
                placeholder="architecture"
              />
            </div>
            <div className="space-y-1.5">
              <label className="text-xs font-medium">Participants</label>
              <div className="flex flex-wrap gap-2">
                {bots.map((b) => {
                  const checked = roomBots.includes(b.id);
                  return (
                    <button
                      key={b.id}
                      type="button"
                      onClick={() =>
                        setRoomBots((prev) =>
                          prev.includes(b.id) ? prev.filter((x) => x !== b.id) : [...prev, b.id]
                        )
                      }
                      className={`rounded-md border px-2.5 py-1 text-xs cursor-pointer ${
                        checked
                          ? "border-primary bg-primary text-primary-foreground"
                          : "border-border bg-secondary text-muted-foreground"
                      }`}
                    >
                      {b.name}
                    </button>
                  );
                })}
              </div>
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateRoomOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default" disabled={roomBots.length === 0}>
                Create Room
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Add Remote Host */}
      <Dialog open={addHostOpen} onOpenChange={setAddHostOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Add Remote Tailscale Host</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleAddHost} className="space-y-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-xs font-medium">Host Name</label>
                <Input
                  required
                  value={hostName}
                  onChange={(e) => setHostName(e.target.value)}
                  placeholder="mac-studio"
                />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Tailscale Name (optional)</label>
                <Input
                  value={hostTailscale}
                  onChange={(e) => setHostTailscale(e.target.value)}
                  className="font-mono"
                  placeholder="mac-studio.ts.net"
                />
              </div>
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">WebSocket URL</label>
              <Input
                required
                value={hostUrl}
                onChange={(e) => setHostUrl(e.target.value)}
                className="font-mono"
                placeholder="ws://mac-studio.ts.net:7420/ws"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">Auth Token Env (optional)</label>
              <Input
                value={hostAuthEnv}
                onChange={(e) => setHostAuthEnv(e.target.value)}
                className="font-mono"
                placeholder="HESPA_REMOTE_TOKEN"
              />
              <p className="text-[11px] text-muted-foreground">
                Environment variable name (or <code className="font-mono">secret:ref</code>) holding
                the peer bearer token.
              </p>
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setAddHostOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                Add Host
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Edit Remote Host Auth */}
      <Dialog open={Boolean(editingHost)} onOpenChange={(o) => !o && setEditingHost(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2">
              <KeyRound className="h-4 w-4 text-muted-foreground" />
              Remote Host Auth · {editingHost?.name}
            </DialogTitle>
            <DialogDescription className="font-mono text-[11px] break-all">
              {editingHost?.ws_url}
            </DialogDescription>
          </DialogHeader>
          {editingHost && (
            <form onSubmit={handleEditHostAuth} className="space-y-3">
              <div className="space-y-1">
                <label className="text-xs font-medium">Auth Token Env</label>
                <Input
                  value={editHostAuthEnv}
                  onChange={(e) => setEditHostAuthEnv(e.target.value)}
                  className="font-mono"
                  placeholder="HESPA_REMOTE_TOKEN"
                />
                <p className="text-[11px] text-muted-foreground">
                  Leave blank to clear bearer authentication for this remote peer.
                </p>
              </div>
              <DialogFooter className="flex-row items-center justify-between sm:justify-between">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    if (setHostAuth(editingHost.id, null)) {
                      setEditHostAuthEnv("");
                      setEditingHost(null);
                    }
                  }}
                >
                  Clear Auth
                </Button>
                <div className="flex items-center gap-2">
                  <Button type="button" variant="outline" onClick={() => setEditingHost(null)}>
                    Cancel
                  </Button>
                  <Button type="submit" variant="default">
                    Save Auth Env
                  </Button>
                </div>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>

      {/* Worktree Output */}
      <Dialog open={Boolean(worktreeResult)} onOpenChange={(o) => !o && setWorktreeResult(null)}>
        <DialogContent className="max-w-3xl">
          <DialogHeader>
            <DialogTitle>{worktreeResult?.title || "Worktree"}</DialogTitle>
          </DialogHeader>
          <pre className="max-h-[60vh] overflow-auto rounded-lg border border-border bg-background p-3 font-mono text-xs whitespace-pre-wrap text-foreground">
            {worktreeResult?.output || "(no changes)"}
          </pre>
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => {
                if (worktreeResult?.output) {
                  void copyToClipboard(worktreeResult.output);
                  showToast("Copied output", true);
                }
              }}
            >
              <Copy className="h-3.5 w-3.5" />
              Copy
            </Button>
            <Button variant="default" onClick={() => setWorktreeResult(null)}>
              Close
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Rewind Checkpoints */}
      <Dialog open={rewindOpen} onOpenChange={setRewindOpen}>
        <DialogContent className={rewindPreview ? "sm:max-w-2xl" : undefined}>
          <DialogHeader>
            <DialogTitle>
              {rewindPreview ? "Restore checkpoint?" : "Turn Checkpoints (/rewind)"}
            </DialogTitle>
          </DialogHeader>
          {rewindPreview ? (
            <RewindPreviewBody preview={rewindPreview} />
          ) : (
            <div className="max-h-72 space-y-2 overflow-y-auto">
              {checkpointsLoading ? (
                <div className="py-8 text-center text-xs text-muted-foreground">
                  Loading checkpoints…
                </div>
              ) : checkpoints.length === 0 ? (
                <div className="py-8 text-center text-xs text-muted-foreground">
                  No Git checkpoints available for this session.
                </div>
              ) : (
                checkpoints.map((cp) => (
                  <div
                    key={cp.id}
                    className="flex items-center justify-between gap-2 rounded-lg border border-border bg-muted/30 p-3"
                  >
                    <div className="min-w-0">
                      <div className="truncate text-xs font-medium text-foreground">{cp.label}</div>
                      <div className="font-mono text-[11px] text-muted-foreground">
                        {cp.git_head.slice(0, 8)} · {formatDateTime(cp.created_at)}
                      </div>
                    </div>
                    <Button variant="outline" size="xs" onClick={() => previewRewind(cp)}>
                      <RotateCcw className="h-3 w-3" />
                      Restore…
                    </Button>
                  </div>
                ))
              )}
            </div>
          )}
          <DialogFooter>
            {rewindPreview ? (
              <>
                <Button variant="outline" onClick={cancelRewindPreview}>
                  Back
                </Button>
                <Button
                  variant="default"
                  disabled={rewindPreview.loading || Boolean(rewindPreview.error)}
                  onClick={confirmRewind}
                >
                  <RotateCcw className="h-3.5 w-3.5" />
                  Restore
                </Button>
              </>
            ) : (
              <>
                <Button
                  variant="outline"
                  onClick={undoRewind}
                  title="Bring back the files from before the last restore"
                >
                  <Undo2 className="h-3.5 w-3.5" />
                  Undo last restore
                </Button>
                <Button variant="outline" onClick={() => setRewindOpen(false)}>
                  Close
                </Button>
              </>
            )}
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Deliverable Image Lightbox */}
      <Dialog open={Boolean(lightbox)} onOpenChange={(o) => !o && setLightbox(null)}>
        <DialogContent className="max-w-4xl">
          <DialogHeader>
            <DialogTitle className="font-mono text-sm">{lightbox?.filename || "Preview"}</DialogTitle>
          </DialogHeader>
          {lightbox && (
            <div className="flex max-h-[70vh] items-center justify-center overflow-auto rounded-lg bg-muted/30 p-2">
              <img
                src={lightbox.src}
                alt={lightbox.filename}
                className="max-h-[65vh] max-w-full rounded-md object-contain"
              />
            </div>
          )}
          <DialogFooter>
            {lightbox && (
              <Button variant="default" size="sm" asChild>
                <a href={lightbox.src} download={lightbox.filename}>
                  <Download className="h-3.5 w-3.5" />
                  Download
                </a>
              </Button>
            )}
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Reusable Destructive / Action Confirmation Dialog */}
      <Dialog open={Boolean(confirmDialog)} onOpenChange={(o) => !o && closeConfirmDialog()}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>{confirmDialog?.title || "Confirm Action"}</DialogTitle>
            <DialogDescription>{confirmDialog?.description}</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={closeConfirmDialog}>
              Cancel
            </Button>
            <Button
              variant={confirmDialog?.destructive ? "destructive" : "default"}
              onClick={() => {
                const fn = confirmDialog?.onConfirm;
                closeConfirmDialog();
                fn?.();
              }}
            >
              {confirmDialog?.confirmLabel || "Confirm"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

/** What a checkpoint restore changes: files with status and line counts, patches on demand. */
function RewindPreviewBody({ preview }: { preview: RewindPreviewState }) {
  if (preview.loading) {
    return (
      <div className="py-8 text-center text-xs text-muted-foreground">Loading the changes…</div>
    );
  }
  if (preview.error) {
    return <div className="py-4 text-xs text-destructive">Cannot restore: {preview.error}</div>;
  }
  const additions = preview.files.reduce((n, f) => n + f.additions, 0);
  const deletions = preview.files.reduce((n, f) => n + f.deletions, 0);
  return (
    <div className="space-y-3">
      <div className="space-y-1 text-xs text-muted-foreground">
        <div>
          <span className="font-medium text-foreground">{preview.label}</span>
        </div>
        <div>
          {preview.files.length === 0
            ? "No file changes: the workspace already matches this checkpoint."
            : `${preview.files.length} file(s) change in `}
          {preview.files.length > 0 && (
            <span className="font-mono">{preview.workspace}</span>
          )}
          {preview.files.length > 0 && (
            <>
              {" "}
              (<span className="text-emerald-500">+{additions}</span>{" "}
              <span className="text-destructive">−{deletions}</span>). Untracked
              files are kept.
            </>
          )}
        </div>
        <div>The current state is saved first, so you can undo the restore afterwards.</div>
      </div>
      {preview.files.length > 0 && (
        <div className="max-h-80 space-y-1 overflow-y-auto">
          {preview.files.map((f) => (
            <details key={f.path} className="rounded-md border border-border bg-muted/30">
              <summary className="flex cursor-pointer items-center gap-2 px-2.5 py-1.5 text-xs">
                <span className="w-4 font-mono text-muted-foreground">{f.status}</span>
                <span className="min-w-0 flex-1 truncate font-mono text-foreground">{f.path}</span>
                <span className="font-mono text-emerald-500">+{f.additions}</span>
                <span className="font-mono text-destructive">−{f.deletions}</span>
              </summary>
              {f.patch ? (
                <pre className="max-h-64 overflow-auto border-t border-border px-2.5 py-2 font-mono text-[11px] leading-relaxed text-muted-foreground">
                  {f.patch}
                </pre>
              ) : (
                <div className="border-t border-border px-2.5 py-2 text-[11px] text-muted-foreground">
                  Patch not shown (too large).
                </div>
              )}
            </details>
          ))}
        </div>
      )}
    </div>
  );
}
