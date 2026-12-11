// Channel bridges (Telegram, Discord, Slack, Matrix, Signal, Email): labels and the live
// status view shared by the Channels dialog, the Inbox pairing list and the routine forms.

import {
  CHANNEL_KINDS,
  type ChannelKind,
  type ChannelSendReport,
  type ChannelState,
  type ChannelStatus,
} from "./types";

const CHANNEL_LABELS: Record<ChannelKind, string> = {
  telegram: "Telegram",
  discord: "Discord",
  slack: "Slack",
  matrix: "Matrix",
  signal: "Signal",
  email: "Email",
};

/** Display name of a channel ("Telegram", "Matrix", …); unknown kinds pass through. */
export function channelLabel(channel: ChannelKind | string): string {
  return CHANNEL_LABELS[channel as ChannelKind] ?? channel;
}

const STATE_LABELS: Record<ChannelState, string> = {
  not_configured: "not configured",
  starting: "starting",
  connected: "connected",
  degraded: "degraded",
  failed: "failed",
};

export function channelStateLabel(state: ChannelState | string): string {
  return STATE_LABELS[state as ChannelState] ?? String(state);
}

/** Badge variant for a channel state (neutral unless something needs attention). */
export function channelStateVariant(
  state: ChannelState | string
): "success" | "warning" | "destructive" | "secondary" | "outline" {
  switch (state) {
    case "connected":
      return "success";
    case "degraded":
      return "warning";
    case "failed":
      return "destructive";
    case "starting":
      return "secondary";
    default:
      return "outline";
  }
}

/**
 * Normalizes a `channel_statuses` payload: every known channel exactly once, in display
 * order (missing ones as `not_configured`), unknown channel kinds kept at the end.
 */
export function normalizeChannelStatuses(raw: unknown, now = new Date()): ChannelStatus[] {
  const list = Array.isArray(raw) ? (raw as ChannelStatus[]) : [];
  const byKind = new Map<string, ChannelStatus>();
  for (const s of list) {
    if (s && typeof s.channel === "string" && !byKind.has(s.channel)) byKind.set(s.channel, s);
  }
  const out: ChannelStatus[] = CHANNEL_KINDS.map(
    (channel) =>
      byKind.get(channel) ?? {
        channel,
        state: "not_configured",
        allowed_chats: 0,
        routes: 0,
        outbound_pending: 0,
        updated_at: now.toISOString(),
      }
  );
  for (const [kind, s] of byKind) {
    if (!(CHANNEL_KINDS as string[]).includes(kind)) out.push(s);
  }
  return out;
}

/** How many channels are configured, and how many of those need attention. */
export function channelSummary(statuses: ChannelStatus[]): {
  configured: number;
  connected: number;
  attention: number;
} {
  const configured = statuses.filter((s) => s.state !== "not_configured");
  return {
    configured: configured.length,
    connected: configured.filter((s) => s.state === "connected").length,
    attention: configured.filter((s) => s.state === "failed" || s.state === "degraded").length,
  };
}

/** `just now`, `5 min ago`, `3 h ago`, `2 d ago`; `—` when missing or invalid. */
export function relativeTime(iso: string | null | undefined, now = Date.now()): string {
  if (!iso) return "—";
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return "—";
  const secs = Math.max(0, Math.round((now - t) / 1000));
  if (secs < 60) return "just now";
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins} min ago`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `${hours} h ago`;
  return `${Math.round(hours / 24)} d ago`;
}

/** Help text for routine `deliver_to` targets. */
export const DELIVER_TO_HELP =
  "inbox, ntfy, telegram[:chat], discord[:channel], slack[:channel], matrix[:room], signal[:number], email[:address]";

/** One line for a `channel_sent` report (mirrors `ChannelSendReport::summary`). */
export function channelSendSummary(report: ChannelSendReport): string {
  if (report.error) return `Not sent to ${report.target}: ${report.error}`;
  const files = report.files === 0 ? "" : report.files === 1 ? " (1 file)" : ` (${report.files} files)`;
  return `Sent to ${report.delivered_to.join(", ")}${files}.`;
}

/**
 * Splits `/send <target> [text]`. The target is `channel[:chat]`; returns `null` when the
 * channel is unknown.
 */
export function parseSendCommand(
  arg: string
): { target: string; text: string; file: string | null } | null {
  const trimmed = arg.trim();
  const idx = trimmed.search(/\s/);
  const target = idx === -1 ? trimmed : trimmed.slice(0, idx);
  let text = idx === -1 ? "" : trimmed.slice(idx).trim();
  const channel = target.split(":", 1)[0]?.toLowerCase() ?? "";
  if (!(CHANNEL_KINDS as string[]).includes(channel)) return null;
  // `--file <path>` (or `--file "<path with spaces>"`) right after the target attaches a
  // file from the daemon host.
  let file: string | null = null;
  const flag = /^--file\s+(?:"([^"]+)"|(\S+))\s*/.exec(text);
  if (flag) {
    file = flag[1] ?? flag[2] ?? null;
    text = text.slice(flag[0].length).trim();
  }
  return { target, text, file };
}
