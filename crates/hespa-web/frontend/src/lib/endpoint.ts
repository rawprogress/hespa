// OpenAI-compatible endpoint bots (mirrors `hespa_proto::endpoint`): an ACP bot on the
// OpenCode preset with a `custom_endpoint` auth mode. The daemon lists the endpoint's
// models (`list_endpoint_models`) and stores keys in `<data_dir>/secrets.env`.
import type { AcpAgentConfig, AuthMode, Bot, EndpointModelInfo, EngineKind } from "./types";

export const OPENCODE_PRESET = "opencode";
export const MANAGED_KEY_ENV_PREFIX = "HESPA_BOT_KEY_";
/** Engine choice shown in the bot forms for endpoint bots (not an `EngineKind`). */
export const ENDPOINT_ENGINE = "openai_compatible";
export type EngineChoice = EngineKind | typeof ENDPOINT_ENGINE;

export interface BotEndpoint {
  baseUrl: string;
  apiKeyEnv: string;
}

export function isEndpointConfig(
  engine: EngineKind,
  acp: AcpAgentConfig | null | undefined,
  auth: AuthMode | null | undefined
): boolean {
  return (
    engine === "acp" &&
    auth?.kind === "custom_endpoint" &&
    !(acp?.command || "").trim() &&
    (acp?.preset || "").trim().toLowerCase() === OPENCODE_PRESET
  );
}

/** Endpoint settings of an endpoint bot, else `null`. */
export function botEndpoint(
  bot: Pick<Bot, "engine" | "acp" | "auth_mode"> | null | undefined
): BotEndpoint | null {
  if (!bot || !isEndpointConfig(bot.engine, bot.acp, bot.auth_mode)) return null;
  const auth = bot.auth_mode;
  if (auth.kind !== "custom_endpoint") return null;
  return { baseUrl: auth.base_url, apiKeyEnv: auth.api_key_env };
}

/** Masked description of the key source: `stored (••••••••)`, `$VAR` or `none`. */
export function endpointKeyLabel(apiKeyEnv: string): string {
  const env = apiKeyEnv.trim();
  if (!env) return "none";
  if (env.startsWith(MANAGED_KEY_ENV_PREFIX)) return "stored (••••••••)";
  return `$${env}`;
}

/** Same rules as the daemon: http(s) only, no trailing `/`, pasted `/models` or
 * `/chat/completions` suffixes dropped. Returns `{ error }` for invalid input. */
export function normalizeBaseUrl(raw: string): { url: string } | { error: string } {
  let url = raw.trim().replace(/\/+$/, "");
  if (!url) return { error: "The endpoint base URL is empty" };
  const lower = url.toLowerCase();
  const rest = lower.startsWith("https://")
    ? lower.slice(8)
    : lower.startsWith("http://")
      ? lower.slice(7)
      : null;
  if (rest === null) return { error: "The base URL must start with http:// or https://" };
  if (!rest || rest.startsWith("/")) return { error: "The base URL has no host" };
  if (/\s/.test(url)) return { error: "The base URL contains whitespace" };
  for (const suffix of ["/chat/completions", "/completions", "/models"]) {
    if (url.toLowerCase().endsWith(suffix)) {
      url = url.slice(0, url.length - suffix.length).replace(/\/+$/, "");
    }
  }
  return { url };
}

export function endpointHost(baseUrl: string): string {
  const rest = baseUrl.includes("://") ? baseUrl.split("://")[1] : baseUrl;
  const host = rest.split(/[/?#]/)[0] || rest;
  const at = host.lastIndexOf("@");
  return at >= 0 ? host.slice(at + 1) : host;
}

export function compactTokens(tokens: number): string {
  if (tokens >= 1_000_000 && tokens % 1_000_000 === 0) return `${tokens / 1_000_000}M`;
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1)}M`;
  if (tokens >= 1_000) return `${Math.floor(tokens / 1_000)}k`;
  return String(tokens);
}

export function modelLabel(m: EndpointModelInfo): string {
  return m.name?.trim() || m.id;
}

export function lacksTools(m: EndpointModelInfo): boolean {
  return m.supports_tools === false;
}

/** `128k ctx · tools · vision`, or `no tool calling` when the endpoint says so. */
export function capabilityHint(m: EndpointModelInfo): string {
  const parts: string[] = [];
  if (m.context_length && m.context_length > 0) parts.push(`${compactTokens(m.context_length)} ctx`);
  if (m.supports_tools === true) parts.push("tools");
  if (m.supports_tools === false) parts.push("no tool calling");
  if (m.supports_vision === true) parts.push("vision");
  if (m.supports_reasoning === true) parts.push("reasoning");
  if (m.offline) parts.push("offline");
  return parts.join(" · ");
}

/** Every whitespace-separated term occurs in the id, name or owner (case-insensitive). */
export function modelMatches(m: EndpointModelInfo, query: string): boolean {
  const hay = `${m.id} ${m.name || ""} ${m.owned_by || ""}`.toLowerCase();
  return query
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .every((term) => hay.includes(term));
}

export function filterModels(models: EndpointModelInfo[], query: string): EndpointModelInfo[] {
  return models.filter((m) => modelMatches(m, query));
}

/** Model list of the open endpoint form / switch (from `endpoint_models` replies). */
export interface EndpointModelsState {
  baseUrl: string;
  models: EndpointModelInfo[];
  loading: boolean;
  cached: boolean;
  error: string | null;
}

export const EMPTY_ENDPOINT_MODELS: EndpointModelsState = {
  baseUrl: "",
  models: [],
  loading: false,
  cached: false,
  error: null,
};

/** The `create_bot` spec of an endpoint bot (the key follows with `set_bot_api_key`). */
export function endpointCreateSpec(opts: {
  name: string;
  workspacePath: string;
  baseUrl: string;
  model: string;
  permissions: Bot["permissions"];
  persona?: string;
}) {
  return {
    name: opts.name,
    engine: "acp" as EngineKind,
    workspace_path: opts.workspacePath,
    persona: opts.persona || "",
    model: opts.model.trim() || null,
    permissions: opts.permissions,
    acp: { preset: OPENCODE_PRESET },
    auth_mode: { kind: "custom_endpoint", base_url: opts.baseUrl, api_key_env: "" } as AuthMode,
  };
}

/** The endpoint list as model-switch options (models without tool calling are marked). */
export function endpointModelOptions(
  state: EndpointModelsState,
  baseUrl: string
): { id: string; display_name: string }[] {
  if (state.baseUrl !== baseUrl) return [];
  return state.models.map((m) => ({
    id: m.id,
    display_name: lacksTools(m) ? `${modelLabel(m)} (no tool calling)` : modelLabel(m),
  }));
}
