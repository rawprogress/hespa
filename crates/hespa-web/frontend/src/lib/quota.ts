// Engine usage limits (`QuotaStats.engines`): labels, tones and summaries for the Quota
// view and the top bar.
import type { EngineKind, EngineQuota, QuotaStats, QuotaWindow } from "./types";

export type QuotaTone = "ok" | "near" | "limited" | "muted";

/** Share of a window (percent) shown as near its limit (`QUOTA_NEAR_LIMIT_PCT`). Display
 *  only: nothing is held back because of engine usage. */
export const NEAR_LIMIT_PCT = 80;

/** Engines of a quota report; older daemons send none. */
export function engineQuotas(stats: QuotaStats | null | undefined): EngineQuota[] {
  return stats?.engines ?? [];
}

/** Highest use among the windows that have not reset since they were observed. */
export function maxUsedPct(quota: EngineQuota): number | null {
  let max: number | null = null;
  for (const w of quota.windows) {
    if (w.stale) continue;
    const used = w.used_pct ?? (w.limited ? 100 : null);
    if (used != null && (max == null || used > max)) max = used;
  }
  return max;
}

/** Color tone of one window bar. */
export function windowTone(w: QuotaWindow): QuotaTone {
  if (w.stale || w.used_pct == null) return w.limited && !w.stale ? "limited" : "muted";
  if (w.limited || w.used_pct >= 100) return "limited";
  if (w.used_pct >= NEAR_LIMIT_PCT) return "near";
  return "ok";
}

/** Status badge text of an engine card. */
export function engineStatusLabel(quota: EngineQuota): string {
  if (!quota.reported) return "Not reported by this engine";
  switch (quota.status) {
    case "ok":
      return "OK";
    case "near":
      return "Near limit";
    case "limited":
      return "Limited";
    default:
      return "Unknown";
  }
}

/** `just now`, `3m ago`, `2h ago`, `4d ago`. */
export function quotaAge(observedAt: number, nowSecs: number): string {
  const secs = Math.max(0, nowSecs - observedAt);
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86400) return `${Math.floor(secs / 3600)}h ago`;
  return `${Math.floor(secs / 86400)}d ago`;
}

/** Reset time in local time: `14:05` today, `Fri 14:05` otherwise. */
export function resetLabel(resetsAt: number, nowSecs: number, locale?: string): string {
  const at = new Date(resetsAt * 1000);
  const now = new Date(nowSecs * 1000);
  const time = at.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });
  if (at.toDateString() === now.toDateString()) return time;
  const day = at.toLocaleDateString(locale, { weekday: "short" });
  return `${day} ${time}`;
}

/** Highest current window of `engine`, if it reported one. */
export function engineUtilization(
  stats: QuotaStats | null | undefined,
  engine: EngineKind | null | undefined
): number | null {
  if (!engine) return null;
  const quota = engineQuotas(stats).find((q) => q.engine === engine);
  return quota ? maxUsedPct(quota) : null;
}

/** Top-bar utilization: the given engine's highest current window, else the legacy
 *  last-reported value. */
export function topbarUtilization(
  stats: QuotaStats | null | undefined,
  engine: EngineKind | null | undefined
): number | null {
  return engineUtilization(stats, engine) ?? stats?.utilization_pct ?? null;
}
