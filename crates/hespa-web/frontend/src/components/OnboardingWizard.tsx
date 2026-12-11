import { useEffect, useState } from "react";
import {
  ArrowLeft,
  ArrowRight,
  Bot as BotIcon,
  Check,
  CheckCircle2,
  Copy,
  Palette,
  Sparkles,
  Terminal,
  AlertTriangle,
  CircleDashed,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect } from "@/components/ui/input";
import type { EngineKind, PermissionMode } from "@/lib/types";
import {
  CommandChip,
  ENGINE_LABELS,
  EngineReadinessNote,
  PermissionModeField,
  choiceReadiness,
  engineChoiceLabel,
} from "@/components/BotFormParts";
import { EndpointBotFields } from "@/components/EndpointBotFields";
import {
  ENDPOINT_ENGINE,
  endpointCreateSpec,
  normalizeBaseUrl,
  type EngineChoice,
} from "@/lib/endpoint";
import {
  DEFAULT_PERMISSION_MODE,
  OPENCODE_INSTALL_COMMAND,
  availabilityReadiness,
  endpointReadiness,
  installCommand,
  readinessMessage,
  signInCommand,
} from "@/lib/readiness";
import { THEME_MODES, useHespa } from "@/lib/store";
import { cn } from "@/lib/utils";
import { RecipeList } from "@/components/RecipeGallery";

const ONBOARDING_DISMISSED_KEY = "hespa_onboarding_dismissed";

const ENGINE_INSTALL_HINTS = Object.fromEntries(
  (Object.keys(ENGINE_LABELS) as EngineKind[]).map((engine) => [
    engine,
    {
      label: ENGINE_LABELS[engine],
      installCmd: installCommand(engine),
      loginCmd: signInCommand(engine) ?? undefined,
    },
  ])
) as Record<EngineKind, { label: string; installCmd: string; loginCmd?: string }>;

export function OnboardingWizard() {
  const {
    onboardingOpen,
    setOnboardingOpen,
    engines,
    theme,
    setTheme,
    sendFrame,
    showToast,
    bots,
    galleryEntries,
    refreshCatalog,
    applyGalleryRecipes,
    createBotWithKey,
  } = useHespa();

  const [step, setStep] = useState<0 | 1 | 2>(0);
  const [createdName, setCreatedName] = useState<string | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [name, setName] = useState("main");
  const [workspace, setWorkspace] = useState("./workspace");
  const [engine, setEngine] = useState<EngineChoice>("claude_code");
  const [permissions, setPermissions] = useState<PermissionMode>(DEFAULT_PERMISSION_MODE);
  const [baseUrl, setBaseUrl] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [model, setModel] = useState("");

  const visibleEngines = engines.filter(
    (e) => e.available || e.engine !== "gemini"
  );
  const readyEngines = visibleEngines.filter((e) => e.available);
  // First-bot engines: the CLI engines (ACP agents are set up in New Bot) and an endpoint.
  const engineChoices: EngineChoice[] = [
    ...(visibleEngines.length > 0
      ? visibleEngines.map((e) => e.engine).filter((e) => e !== "acp")
      : (["claude_code", "codex", "antigravity"] as EngineKind[])),
    ENDPOINT_ENGINE,
  ];
  const selected = choiceReadiness(engines, engine);
  const blocked = selected.readiness === "missing";
  const endpointState = endpointReadiness(engines);

  useEffect(() => {
    if (!onboardingOpen) return;
    setStep(0);
    setCreatedName(null);
    setPicked([]);
    refreshCatalog();
    // Prefer an engine that is ready, then one that only needs a sign-in.
    const preferred =
      visibleEngines.find((e) => e.engine !== "acp" && availabilityReadiness(e) === "ready") ??
      visibleEngines.find((e) => e.engine !== "acp" && availabilityReadiness(e) === "sign_in");
    if (preferred) setEngine(preferred.engine);
  }, [onboardingOpen]); // eslint-disable-line react-hooks/exhaustive-deps

  const dismiss = () => {
    try {
      localStorage.setItem(ONBOARDING_DISMISSED_KEY, "1");
    } catch {
      // ignore storage quota / private mode errors
    }
    setOnboardingOpen(false);
  };

  const copyCommand = async (key: string, cmd: string) => {
    try {
      await navigator.clipboard.writeText(cmd);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1600);
    } catch {
      showToast("Copy failed — select command manually.", false);
    }
  };

  const handleCreate = (e: React.FormEvent) => {
    e.preventDefault();
    const trimmedName = name.trim();
    const trimmedWs = workspace.trim();
    if (!trimmedName || !trimmedWs) return;
    if (blocked) {
      // Never create a bot that cannot run.
      showToast(
        readinessMessage(selected.name, selected.readiness, selected.fix) ||
          "The engine is not installed",
        false
      );
      return;
    }
    if (engine === ENDPOINT_ENGINE) {
      const url = normalizeBaseUrl(baseUrl);
      if ("error" in url) {
        showToast(url.error, false);
        return;
      }
      const spec = endpointCreateSpec({
        name: trimmedName,
        workspacePath: trimmedWs,
        baseUrl: url.url,
        model,
        permissions,
      });
      if (!createBotWithKey(spec, apiKey)) return;
      setApiKey("");
      setCreatedName(trimmedName);
      setStep(2);
      return;
    }
    sendFrame({
      type: "create_bot",
      spec: {
        name: trimmedName,
        engine,
        model: null,
        effort: "default",
        auth_mode: { kind: "subscription" },
        workspace_path: trimmedWs,
        persona: "",
        permissions,
      },
    });
    setCreatedName(trimmedName);
    setStep(2);
  };

  const createdBot = createdName ? bots.find((b) => b.name === createdName) : undefined;

  const togglePick = (id: string) =>
    setPicked((cur) => (cur.includes(id) ? cur.filter((x) => x !== id) : [...cur, id]));

  const finishRecipes = () => {
    if (createdBot && picked.length > 0) {
      const recipes = galleryEntries
        .filter((e) => picked.includes(e.recipe.id))
        .map((e) => e.recipe);
      applyGalleryRecipes(createdBot.id, recipes);
    }
    dismiss();
  };

  return (
    <Dialog
      open={onboardingOpen}
      onOpenChange={(open) => {
        if (!open) dismiss();
      }}
    >
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <div className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
            <Sparkles className="h-3.5 w-3.5 text-foreground" />
            <span>Step {step + 1} of 3</span>
          </div>
          <DialogTitle>
            {step === 0
              ? "Welcome to Hespa · Engines & Theme"
              : step === 1
                ? "Create Your First Bot"
                : "Ready-made Routines"}
          </DialogTitle>
          <DialogDescription>
            {step === 0
              ? "Inspect detected agent CLIs, copy official install commands for missing engines, and pick your workspace theme."
              : step === 1
                ? "Pick a name, a workspace folder, an engine that is ready, and how much the bot may do on its own."
                : "Optional: pick routines for your new bot. You can edit, pause or delete them later in Routines."}
          </DialogDescription>
        </DialogHeader>

        {step === 0 ? (
          <div className="space-y-4">
            <div className="space-y-2">
              <div className="flex items-center justify-between text-xs font-medium text-foreground">
                <span>Detected Engine CLIs</span>
                <span className="font-mono text-[11px] text-muted-foreground">
                  {readyEngines.length} ready
                </span>
              </div>

              <div className="divide-y divide-border rounded-lg border border-border bg-card">
                {(visibleEngines.length > 0
                  ? visibleEngines
                  : ([
                      {
                        engine: "claude_code",
                        available: false,
                        logged_in: false,
                        version: null,
                        models: [],
                      },
                      {
                        engine: "codex",
                        available: false,
                        logged_in: false,
                        version: null,
                        models: [],
                      },
                      {
                        engine: "antigravity",
                        available: false,
                        logged_in: false,
                        version: null,
                        models: [],
                      },
                    ] as typeof visibleEngines)
                ).map((eng) => {
                  const hint = ENGINE_INSTALL_HINTS[eng.engine];
                  const modelCount = eng.models?.length ?? 0;
                  const copyTarget =
                    eng.available && !eng.logged_in && hint.loginCmd
                      ? hint.loginCmd
                      : !eng.available
                        ? hint.installCmd
                        : null;

                  return (
                    <div key={eng.engine} className="space-y-1.5 px-3 py-2.5">
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2 text-xs font-medium text-foreground">
                          {eng.available && eng.logged_in ? (
                            <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                          ) : eng.available ? (
                            <AlertTriangle className="h-3.5 w-3.5 text-amber-500" />
                          ) : (
                            <CircleDashed className="h-3.5 w-3.5 text-muted-foreground" />
                          )}
                          <span>{hint.label}</span>
                        </div>
                        <span
                          className={cn(
                            "rounded-full px-2 py-0.5 font-mono text-[10.5px]",
                            eng.available && eng.logged_in
                              ? "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                              : eng.available
                                ? "bg-amber-500/15 text-amber-600 dark:text-amber-400"
                                : "bg-secondary text-muted-foreground"
                          )}
                        >
                          {eng.available && eng.logged_in
                            ? `${eng.version || "ready"}${modelCount > 0 ? ` · ${modelCount} models` : ""}`
                            : eng.available
                              ? "installed · sign in"
                              : "not installed"}
                        </span>
                      </div>

                      {copyTarget && (
                        <div className="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-background px-2.5 py-1.5">
                          <code className="truncate font-mono text-[11px] text-muted-foreground">
                            {copyTarget}
                          </code>
                          <button
                            type="button"
                            onClick={() => copyCommand(eng.engine, copyTarget)}
                            className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer"
                            title="Copy command"
                          >
                            {copiedKey === eng.engine ? (
                              <>
                                <Check className="h-3 w-3 text-emerald-500" />
                                Copied
                              </>
                            ) : (
                              <>
                                <Copy className="h-3 w-3" />
                                Copy
                              </>
                            )}
                          </button>
                        </div>
                      )}
                    </div>
                  );
                })}
                <div className="space-y-1.5 px-3 py-2.5" data-testid="onboarding-endpoint-row">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 text-xs font-medium text-foreground">
                      {endpointState === "missing" ? (
                        <CircleDashed className="h-3.5 w-3.5 text-muted-foreground" />
                      ) : (
                        <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                      )}
                      <span>OpenAI-compatible endpoint</span>
                    </div>
                    <span
                      className={cn(
                        "rounded-full px-2 py-0.5 font-mono text-[10.5px]",
                        endpointState === "missing"
                          ? "bg-secondary text-muted-foreground"
                          : "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400"
                      )}
                    >
                      {endpointState === "missing" ? "needs OpenCode" : "via OpenCode"}
                    </span>
                  </div>
                  <p className="text-[11px] text-muted-foreground">
                    Venice, OpenRouter, Ollama, LM Studio, vLLM or any other OpenAI-compatible API.
                  </p>
                  {endpointState === "missing" && <CommandChip command={OPENCODE_INSTALL_COMMAND} />}
                </div>
              </div>

              <div className="flex items-center gap-2 rounded-lg border border-border/70 bg-secondary/40 px-3 py-2 text-[11.5px] text-muted-foreground">
                <Terminal className="h-3.5 w-3.5 shrink-0" />
                <span>
                  Want guided CLI installation &amp; Tailscale setup? Run{" "}
                  <code className="rounded bg-background px-1 py-0.5 font-mono text-foreground">
                    hespa onboard
                  </code>{" "}
                  in your terminal.
                </span>
              </div>
            </div>

            <div className="space-y-2">
              <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                <Palette className="h-3.5 w-3.5 text-muted-foreground" />
                <span>Appearance Theme</span>
              </div>
              <div className="grid grid-cols-3 gap-2">
                {THEME_MODES.map((m) => {
                  const active = theme === m.id;
                  return (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => setTheme(m.id)}
                      className={cn(
                        "flex flex-col items-start rounded-lg border px-2.5 py-2 text-left transition-colors cursor-pointer",
                        active
                          ? "border-foreground bg-accent text-foreground"
                          : "border-border bg-card text-muted-foreground hover:border-foreground/40 hover:text-foreground"
                      )}
                    >
                      <span className="text-xs font-medium text-foreground">{m.label}</span>
                      <span className="text-[10.5px] text-muted-foreground">
                        {m.isDark ? "Dark" : "Light"}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>

            <DialogFooter>
              <Button type="button" variant="ghost" onClick={dismiss}>
                Skip for now
              </Button>
              <Button type="button" onClick={() => setStep(1)}>
                Continue
                <ArrowRight className="h-3.5 w-3.5" />
              </Button>
            </DialogFooter>
          </div>
        ) : step === 2 ? (
          <div className="space-y-4">
            <RecipeList entries={galleryEntries} picked={picked} onToggle={togglePick} />
            {!createdBot && (
              <div className="text-[11.5px] text-muted-foreground">
                Waiting for the bot to be created… If the daemon reported an error, go back and
                adjust the bot.
              </div>
            )}
            <DialogFooter>
              {!createdBot && (
                <Button type="button" variant="ghost" onClick={() => setStep(1)}>
                  <ArrowLeft className="h-3.5 w-3.5" />
                  Back
                </Button>
              )}
              <Button type="button" variant="ghost" onClick={dismiss}>
                Skip
              </Button>
              <Button
                type="button"
                onClick={finishRecipes}
                disabled={picked.length > 0 && !createdBot}
              >
                <Check className="h-3.5 w-3.5" />
                {picked.length > 0
                  ? `Create ${picked.length} routine${picked.length === 1 ? "" : "s"} & Finish`
                  : "Finish"}
              </Button>
            </DialogFooter>
          </div>
        ) : (
          <form onSubmit={handleCreate} className="space-y-4">
            <div className="space-y-1.5">
              <label htmlFor="onboard-bot-name" className="text-xs font-medium text-foreground">
                Bot Name
              </label>
              <Input
                id="onboard-bot-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="main"
                required
              />
            </div>

            <div className="space-y-1.5">
              <label htmlFor="onboard-bot-ws" className="text-xs font-medium text-foreground">
                Workspace Directory
              </label>
              <Input
                id="onboard-bot-ws"
                value={workspace}
                onChange={(e) => setWorkspace(e.target.value)}
                placeholder="/path/to/your/project"
                className="font-mono text-xs"
                required
              />
            </div>

            <div className="space-y-1.5">
              <label htmlFor="onboard-bot-engine" className="text-xs font-medium text-foreground">
                Engine
              </label>
              <NativeSelect
                id="onboard-bot-engine"
                value={engine}
                onChange={(e) => setEngine(e.target.value as EngineChoice)}
              >
                {engineChoices.map((choice) => {
                  const r = choiceReadiness(engines, choice).readiness;
                  const suffix =
                    r === "missing"
                      ? choice === ENDPOINT_ENGINE
                        ? " · needs OpenCode"
                        : " · not installed"
                      : r === "sign_in"
                        ? " · sign in needed"
                        : "";
                  return (
                    <option key={choice} value={choice}>
                      {engineChoiceLabel(choice)}
                      {suffix}
                    </option>
                  );
                })}
              </NativeSelect>
            </div>
            <EngineReadinessNote name={selected.name} readiness={selected.readiness} fix={selected.fix} />
            {engine === ENDPOINT_ENGINE && (
              <EndpointBotFields
                baseUrl={baseUrl}
                onBaseUrl={setBaseUrl}
                apiKey={apiKey}
                onApiKey={setApiKey}
                model={model}
                onModel={setModel}
              />
            )}

            <PermissionModeField
              id="onboard-bot-perms"
              label="Permissions · what the bot may do without asking"
              value={permissions}
              onChange={setPermissions}
            />

            <DialogFooter>
              <Button type="button" variant="ghost" onClick={() => setStep(0)}>
                <ArrowLeft className="h-3.5 w-3.5" />
                Back
              </Button>
              <Button type="submit" disabled={!name.trim() || !workspace.trim() || blocked}>
                <BotIcon className="h-3.5 w-3.5" />
                Create Bot &amp; Continue
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
