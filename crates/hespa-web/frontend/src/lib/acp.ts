import type { AcpAgentConfig, AcpPresetInfo, EngineAvailability } from "./types";

/**
 * Splits a shell-like command line into words, honoring single and double quotes and
 * backslash escapes outside single quotes (mirrors `split_command_line` in hespa-proto).
 */
export function splitCommandLine(input: string): string[] {
  const words: string[] = [];
  let current = "";
  let inWord = false;
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < input.length; i++) {
    const c = input[i];
    if (quote === "'") {
      if (c === "'") quote = null;
      else current += c;
    } else if (quote === '"') {
      if (c === '"') quote = null;
      else if (c === "\\") {
        if (i + 1 < input.length) current += input[++i];
      } else current += c;
    } else if (/\s/.test(c)) {
      if (inWord) {
        words.push(current);
        current = "";
        inWord = false;
      }
    } else if (c === "'" || c === '"') {
      quote = c;
      inWord = true;
    } else if (c === "\\") {
      if (i + 1 < input.length) current += input[++i];
      inWord = true;
    } else {
      current += c;
      inWord = true;
    }
  }
  if (inWord) words.push(current);
  return words;
}

/** `command arg…` with arguments containing whitespace quoted (inverse of `splitCommandLine`). */
export function formatCommandLine(command: string, args: string[] = []): string {
  return [command.trim(), ...args.map((a) => (a === "" || /\s/.test(a) ? `"${a}"` : a))].join(" ");
}

/** Parses `KEY=VALUE` lines (blank lines and `#` comments ignored). Returns an error for bad lines. */
export function parseEnvLines(text: string): { env: Record<string, string>; error: string | null } {
  const env: Record<string, string> = {};
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const eq = line.indexOf("=");
    const key = eq > 0 ? line.slice(0, eq).trim() : "";
    if (!key) return { env, error: `Expected KEY=VALUE, got "${line}"` };
    env[key] = line.slice(eq + 1);
  }
  return { env, error: null };
}

export function formatEnvLines(env: Record<string, string> | undefined): string {
  return Object.entries(env || {})
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
}

/** Sentinel for the "custom command" choice in the ACP preset selector. */
export const ACP_CUSTOM = "__custom__";

/** Editor state for an ACP agent: a preset name or `ACP_CUSTOM`, a command line and env lines. */
export interface AcpDraft {
  choice: string;
  commandLine: string;
  envText: string;
}

export function acpDraftFrom(cfg: AcpAgentConfig | null | undefined, presets: AcpPresetInfo[]): AcpDraft {
  const command = (cfg?.command || "").trim();
  const preset = (cfg?.preset || "").trim();
  if (command) {
    return {
      choice: ACP_CUSTOM,
      commandLine: formatCommandLine(command, cfg?.args),
      envText: formatEnvLines(cfg?.env),
    };
  }
  const fallback = presets.find((p) => p.available)?.name || presets[0]?.name || ACP_CUSTOM;
  return { choice: preset || fallback, commandLine: "", envText: formatEnvLines(cfg?.env) };
}

/** Builds the `acp` spec field from the editor state, or an error message when incomplete. */
export function acpConfigFromDraft(draft: AcpDraft): { config: AcpAgentConfig | null; error: string | null } {
  const { env, error } = parseEnvLines(draft.envText);
  if (error) return { config: null, error };
  const withEnv = (cfg: AcpAgentConfig): AcpAgentConfig =>
    Object.keys(env).length ? { ...cfg, env } : cfg;
  if (draft.choice !== ACP_CUSTOM) {
    return draft.choice.trim()
      ? { config: withEnv({ preset: draft.choice.trim() }), error: null }
      : { config: null, error: "Pick an ACP agent preset or enter a command" };
  }
  const [command, ...args] = splitCommandLine(draft.commandLine);
  if (!command) return { config: null, error: "Enter the ACP agent command, e.g. `opencode acp`" };
  return { config: withEnv({ command, ...(args.length ? { args } : {}) }), error: null };
}

export function acpPresets(engines: EngineAvailability[]): AcpPresetInfo[] {
  return engines.find((e) => e.engine === "acp")?.acp_presets || [];
}

/** Short label for an ACP agent config: the preset name or the command binary name. */
export function acpAgentLabel(cfg: AcpAgentConfig | null | undefined): string | null {
  const command = (cfg?.command || "").trim();
  if (command) return command.split("/").pop() || command;
  const preset = (cfg?.preset || "").trim();
  return preset || null;
}
