import { acpAgentLabel } from "./acp";
import type {
  AcpAgentConfig,
  ContextUsage,
  EngineAvailability,
  EngineKind,
  EngineModelInfo,
} from "./types";

export function uuidv4(): string {
  if (typeof window !== "undefined" && window.crypto?.randomUUID) {
    return window.crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  if (typeof window !== "undefined" && window.crypto?.getRandomValues) {
    window.crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < 16; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function formatBytes(bytes: number): string {
  if (!bytes || bytes <= 0) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function formatTokens(n: number): string {
  if (!n) return "0";
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

/** Token count as `950`, `4.6k`, `84k` or `1.2M` (same wording as TUI and CLI). */
export function compactTokenCount(n: number): string {
  if (n < 1_000) return String(n);
  if (n < 10_000) return `${(n / 1_000).toFixed(1)}k`;
  if (n < 1_000_000) return `${Math.floor((n + 500) / 1_000)}k`;
  return `${(n / 1_000_000).toFixed(1)}M`;
}

/** Context-window fill in percent (0–100), or `null` when the window is unknown. */
export function contextPercent(ctx: ContextUsage | null | undefined): number | null {
  if (!ctx || !ctx.window_tokens) return null;
  return Math.min(100, Math.round((ctx.used_tokens * 100) / ctx.window_tokens));
}

/** Marker text for a `context_compacted` event (same wording as TUI and CLI). */
export function contextCompactedLabel(
  trigger: string,
  pre: number | null | undefined,
  post: number | null | undefined
): string {
  const t = trigger.trim() || "auto";
  if (pre != null && post != null) {
    return `Context compacted (${t}, ${compactTokenCount(pre)} → ${compactTokenCount(post)} tokens)`;
  }
  if (pre != null) return `Context compacted (${t}, ${compactTokenCount(pre)} tokens before)`;
  return `Context compacted (${t})`;
}

export function formatDuration(ms: number): string {
  if (!ms || ms < 0) return "0s";
  if (ms < 1000) return `${ms}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}

export function formatCountdown(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  if (m < 60) return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
  const h = Math.floor(m / 60);
  const rm = m % 60;
  return rm > 0 ? `${h}h ${rm}m` : `${h}h`;
}

export function formatTime(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

/** `Waiting for rate limit reset at HH:MM` (adds the weekday when not today). */
export function parkStatusLine(park: { kind: string; until: string }): string {
  const when = parkUntilLabel(park);
  return when ? `Waiting for rate limit reset at ${when}` : "Waiting for rate limit reset";
}

/** Compact form for overviews: `waiting until HH:MM`. */
export function parkWaitingLabel(park: { until: string }): string {
  const when = parkUntilLabel(park);
  return when ? `waiting until ${when}` : "waiting";
}

/** `HH:MM` local time of the reset (with the weekday when it is not today). */
function parkUntilLabel(park: { until: string }): string {
  const d = new Date(park.until);
  if (Number.isNaN(d.getTime())) return "";
  const sameDay = d.toDateString() === new Date().toDateString();
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
  return sameDay ? time : `${d.toLocaleDateString([], { weekday: "short" })} ${time}`;
}

/** Human label of a staged gate, e.g. `cargo test [final, 900s]`. */
export function gateLabel(gate: { cmd: string; timeout_secs?: number | null; stage?: string }): string {
  const tags: string[] = [];
  if (gate.stage === "final") tags.push("final");
  if (gate.timeout_secs) tags.push(`${gate.timeout_secs}s`);
  return tags.length ? `${gate.cmd} [${tags.join(", ")}]` : gate.cmd;
}

export function formatDateTime(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleString([], {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function shortEngine(engine: EngineKind | string): string {
  if (engine === "claude_code") return "claude";
  if (engine === "codex") return "codex";
  if (engine === "gemini") return "gemini";
  if (engine === "antigravity") return "agy";
  if (engine === "acp") return "acp";
  return String(engine || "cli");
}

/** Toast for a message sent during a running turn, once the daemon recorded it. */
export function steerOutcomeToast(steered: boolean): string {
  return steered ? "Steered active turn" : "Queued for next turn";
}

/** Engine tag for a bot: `acp:<preset or command>` for ACP bots, else `shortEngine`. */
export function botEngineTag(bot: { engine: EngineKind; acp?: AcpAgentConfig | null }): string {
  if (bot.engine === "acp") {
    const agent = acpAgentLabel(bot.acp);
    return agent ? `acp:${agent}` : "acp";
  }
  return shortEngine(bot.engine);
}

export function engineDisplayName(engine: EngineKind | string): string {
  if (engine === "claude_code") return "Claude Code";
  if (engine === "codex") return "Codex CLI";
  if (engine === "gemini") return "Gemini CLI";
  if (engine === "antigravity") return "Antigravity CLI";
  if (engine === "acp") return "ACP agent";
  return String(engine || "CLI");
}

const CLAUDE_FALLBACK_MODELS: EngineModelInfo[] = [
  { id: "opus", display_name: "Opus" },
  { id: "sonnet", display_name: "Sonnet" },
  { id: "haiku", display_name: "Haiku" },
];

export function modelsForEngine(
  engines: EngineAvailability[],
  engine: EngineKind
): EngineModelInfo[] {
  const discovered = engines.find((e) => e.engine === engine)?.models;
  if (discovered && discovered.length > 0) {
    return discovered;
  }
  if (engine === "claude_code") {
    return CLAUDE_FALLBACK_MODELS;
  }
  return [];
}

export function formatModelOption(m: EngineModelInfo, includeId = false): string {
  const name = (m.display_name || "").trim();
  const id = (m.id || "").trim();
  if (!name || name === id) return id;
  return includeId ? `${name} (${id})` : name;
}

export function isEditTool(toolName: string, input: unknown): boolean {
  const n = String(toolName || "").toLowerCase();
  if (!input || typeof input !== "object") return false;
  const obj = input as Record<string, unknown>;
  return (
    (n === "edit" || n === "multiedit" || n === "edit_file") &&
    (typeof obj.old_string === "string" || Array.isArray(obj.edits))
  );
}

export function summarizeToolInput(toolName: string, input: unknown): string {
  if (!input) return "";
  if (typeof input === "string") return input.slice(0, 100);
  if (typeof input !== "object") return String(input);
  const obj = input as Record<string, unknown>;
  const n = String(toolName || "").toLowerCase();
  if (n === "bash" || n === "shell" || n === "run_command") {
    return String(obj.command || obj.cmd || "").slice(0, 120);
  }
  if (obj.file_path) return String(obj.file_path);
  if (obj.path) return String(obj.path);
  if (obj.pattern) return String(obj.pattern);
  if (obj.query) return String(obj.query);
  if (obj.url) return String(obj.url);
  if (obj.title) return String(obj.title);
  if (obj.objective) return String(obj.objective);
  const firstStr = Object.values(obj).find((v) => typeof v === "string" && v.length > 0);
  return firstStr ? String(firstStr).slice(0, 100) : "";
}

export function fileKindBadge(filename?: string, mediaType?: string): string {
  const ext = String(filename || "").split(".").pop()?.toLowerCase() || "";
  const mime = String(mediaType || "").toLowerCase();
  if (mime === "application/pdf" || ext === "pdf") return "PDF";
  if (mime === "image/svg+xml" || ext === "svg") return "SVG";
  if (mime.startsWith("image/")) return "IMG";
  if (mime.startsWith("audio/") || ["mp3", "wav", "ogg", "m4a", "flac", "aac", "opus"].includes(ext)) return "AUDIO";
  if (mime.startsWith("video/") || ["mp4", "webm", "mov", "mkv", "avi"].includes(ext)) return "VIDEO";
  if (["zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar"].includes(ext)) return "ZIP";
  if (["csv", "tsv"].includes(ext) || mime === "text/csv") return "CSV";
  if (["xls", "xlsx"].includes(ext)) return "XLS";
  if (["ppt", "pptx"].includes(ext)) return "PPT";
  if (["doc", "docx", "rtf", "odt"].includes(ext)) return "DOC";
  if (["json", "jsonl", "yaml", "yml", "toml", "xml"].includes(ext)) return "DATA";
  if (["md", "markdown"].includes(ext)) return "MD";
  if (["txt", "log"].includes(ext)) return "TXT";
  if (["rs", "py", "js", "ts", "jsx", "tsx", "go", "java", "c", "cpp", "h", "sh", "sql", "html", "css"].includes(ext)) return "CODE";
  return "FILE";
}

export async function copyToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fallback below
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    document.body.removeChild(ta);
    return true;
  } catch {
    return false;
  }
}

export function handleMarkdownCopyClick(e: { target: EventTarget | null }): void {
  const el = e.target instanceof HTMLElement ? e.target : null;
  const btn = el?.closest<HTMLButtonElement>("[data-copy]");
  if (!btn) return;
  const text = decodeURIComponent(btn.dataset.copy || "");
  void copyToClipboard(text).then((ok) => {
    if (ok) {
      const orig = btn.textContent;
      btn.textContent = "copied";
      window.setTimeout(() => {
        btn.textContent = orig;
      }, 1200);
    }
  });
}

/**
 * Daemon auth token for HTTP requests, if one is still in the URL.
 *
 * The daemon exchanges `?token=` for an HttpOnly `hespa_session` cookie and redirects to a
 * token-free URL, so the page normally never sees the token and requests authenticate with
 * the cookie. The token is never persisted in browser storage; a copy left by older versions
 * is removed.
 */
export function getAuthToken(): string | null {
  try {
    window.sessionStorage.removeItem("hespa-auth-token");
  } catch {
    // storage unavailable
  }
  try {
    const fromUrl = new URLSearchParams(window.location.search).get("token")?.trim();
    return fromUrl || null;
  } catch {
    return null;
  }
}

export function buildAuthHeaders(extra: Record<string, string> = {}): Record<string, string> {
  const tok = getAuthToken();
  if (tok) {
    return { ...extra, Authorization: `Bearer ${tok}` };
  }
  return extra;
}
