// Plain-language helpers for the bot-creation flows (mirrors `hespa_proto::readiness`):
// whether a bot on an engine can run right now, the command that fixes it, and one
// sentence per permission mode saying what the bot may do without asking.
import type { EngineAvailability, EngineKind, PermissionMode } from "./types";
import { OPENCODE_PRESET } from "./endpoint";

/** `ready`: installed and signed in · `sign_in`: installed, no sign-in detected (warn only,
 * detection misses API-key setups) · `missing`: not on PATH, a bot cannot run (block) ·
 * `unknown`: the daemon has not reported it (engine list not loaded, custom ACP command). */
export type EngineReadiness = "ready" | "sign_in" | "missing" | "unknown";

/** How to install OpenCode, the agent behind OpenAI-compatible endpoint bots. */
export const OPENCODE_INSTALL_COMMAND = "npm install -g opencode-ai";

const INSTALL_COMMANDS: Record<EngineKind, string> = {
  claude_code: "curl -fsSL https://claude.ai/install.sh | bash",
  codex: "npm install -g @openai/codex",
  gemini: "npm install -g @google/gemini-cli",
  antigravity: "install the Google Antigravity CLI so that `agy` is on PATH",
  acp: "install an ACP agent on PATH (gemini, agy, opencode, goose)",
};

const SIGN_IN_COMMANDS: Partial<Record<EngineKind, string>> = {
  claude_code: "claude auth login",
  codex: "codex login",
  // Gemini CLI signs in on its first interactive run.
  gemini: "gemini",
};

export function installCommand(engine: EngineKind): string {
  return INSTALL_COMMANDS[engine];
}

export function signInCommand(engine: EngineKind): string | null {
  return SIGN_IN_COMMANDS[engine] ?? null;
}

export function availabilityReadiness(info: EngineAvailability): EngineReadiness {
  if (!info.available) return "missing";
  return info.logged_in ? "ready" : "sign_in";
}

/** Readiness of an ACP preset (`gemini`, `agy`, `opencode`, `goose`). */
export function acpPresetReadiness(
  engines: EngineAvailability[],
  preset: string
): EngineReadiness {
  const name = preset.trim().toLowerCase();
  const info = engines
    .flatMap((e) => e.acp_presets ?? [])
    .find((p) => p.name.toLowerCase() === name);
  if (!info) return "unknown";
  return info.available ? "ready" : "missing";
}

/** Readiness of `engine`; for `acp` the selected preset decides (`acpPreset`). */
export function engineReadiness(
  engines: EngineAvailability[],
  engine: EngineKind,
  acpPreset?: string
): EngineReadiness {
  if (engine === "acp") return acpPresetReadiness(engines, acpPreset || "");
  const info = engines.find((e) => e.engine === engine);
  return info ? availabilityReadiness(info) : "unknown";
}

/** Endpoint bots need OpenCode on PATH. */
export function endpointReadiness(engines: EngineAvailability[]): EngineReadiness {
  return acpPresetReadiness(engines, OPENCODE_PRESET);
}

/** The command that makes a bot on this engine runnable, if any. */
export function fixCommand(engine: EngineKind, readiness: EngineReadiness): string | null {
  if (readiness === "missing") return installCommand(engine);
  if (readiness === "sign_in") return signInCommand(engine);
  return null;
}

/** One plain sentence describing the problem (null when nothing is wrong). */
export function readinessMessage(
  engineName: string,
  readiness: EngineReadiness,
  fix: string | null
): string | null {
  if (readiness === "missing") {
    return `${engineName} is not installed, so a bot on it cannot run.${fix ? ` Install it: \`${fix}\`` : ""}`;
  }
  if (readiness === "sign_in") {
    return `${engineName} is installed but not signed in.${fix ? ` Sign in: \`${fix}\`` : ""}`;
  }
  return null;
}

/** Permission mode a new bot gets unless the user picks another (documented default). */
export const DEFAULT_PERMISSION_MODE: PermissionMode = "bypassPermissions";

export interface PermissionModeInfo {
  value: PermissionMode;
  label: string;
  /** What a bot in this mode may do without asking you. */
  description: string;
}

/** Every permission mode in picker order (labels and sentences match the TUI and CLI). */
export const PERMISSION_MODES: PermissionModeInfo[] = [
  {
    value: "bypassPermissions",
    label: "Autonomous (bypass)",
    description: "Runs shell commands, edits files and uses the network without asking you.",
  },
  {
    value: "acceptEdits",
    label: "Edit files (acceptEdits)",
    description:
      "Edits files in its workspace without asking; asks before shell commands and other risky actions.",
  },
  {
    value: "plan",
    label: "Plan only (plan)",
    description: "Only reads and plans; shows you a plan to approve before it changes anything.",
  },
  {
    value: "manual",
    label: "Ask first (manual)",
    description: "Asks you before every shell command, file edit or other risky action.",
  },
  {
    value: "dontAsk",
    label: "Never ask, deny (dontAsk)",
    description: "Never asks you; anything that would need your approval is refused.",
  },
  {
    value: "auto",
    label: "Auto review (auto)",
    description:
      "The engine's reviewer allows safe actions and asks you about risky ones (Claude Code, Codex).",
  },
];

export function permissionModeInfo(mode: PermissionMode): PermissionModeInfo {
  return PERMISSION_MODES.find((m) => m.value === mode) ?? PERMISSION_MODES[0];
}

/** `base`, or `base-2`, `base-3`, … when a bot already has that name (case-insensitive),
 *  so running onboarding again does not collide with the first bot. */
export function freeBotName(base: string, taken: string[]): string {
  const names = new Set(taken.map((n) => n.toLowerCase()));
  if (!names.has(base.toLowerCase())) return base;
  for (let i = 2; ; i++) {
    const candidate = `${base}-${i}`;
    if (!names.has(candidate.toLowerCase())) return candidate;
  }
}
