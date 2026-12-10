import { describe, expect, it } from "vitest";
import {
  engineQuotas,
  engineStatusLabel,
  maxUsedPct,
  quotaAge,
  resetLabel,
  topbarUtilization,
  windowTone,
} from "./quota";
import type { EngineQuota, QuotaStats, QuotaWindow } from "./types";

const win = (key: string, used: number | null, extra: Partial<QuotaWindow> = {}): QuotaWindow => ({
  key,
  label: key,
  used_pct: used,
  resets_at: null,
  limited: false,
  source: "stream",
  observed_at: 0,
  stale: false,
  ...extra,
});

const quota = (extra: Partial<EngineQuota> = {}): EngineQuota => ({
  engine: "claude_code",
  account: null,
  windows: [],
  status: "unknown",
  reported: true,
  can_refresh: false,
  observed_at: null,
  stale: false,
  error: null,
  ...extra,
});

const stats = (engines: EngineQuota[] | undefined, util: number | null = null): QuotaStats =>
  ({
    utilization_pct: util,
    throttle_pct: 80,
    total_cost_usd: 0,
    cache_hit_ratio: 0,
    bot_costs: [],
    engines,
  }) as QuotaStats;

describe("engine quota helpers", () => {
  it("ignores windows that reset since they were observed", () => {
    const q = quota({ windows: [win("a", 40), win("b", 95, { stale: true }), win("c", null, { limited: true })] });
    expect(maxUsedPct(q)).toBe(100);
    expect(maxUsedPct(quota({ windows: [win("a", 10, { stale: true })] }))).toBeNull();
  });

  it("tones bars by threshold and limit", () => {
    expect(windowTone(win("a", 30), 80)).toBe("ok");
    expect(windowTone(win("a", 80), 80)).toBe("near");
    expect(windowTone(win("a", 100), 80)).toBe("limited");
    expect(windowTone(win("a", 20, { limited: true }), 80)).toBe("limited");
    expect(windowTone(win("a", 99, { stale: true }), 80)).toBe("muted");
    expect(windowTone(win("a", null), 80)).toBe("muted");
  });

  it("labels engines without a surface", () => {
    expect(engineStatusLabel(quota({ reported: false }))).toBe("Not reported by this engine");
    expect(engineStatusLabel(quota({ status: "near" }))).toBe("Near limit");
  });

  it("formats ages and local reset times", () => {
    expect(quotaAge(1000, 1030)).toBe("just now");
    expect(quotaAge(1000, 1000 + 180)).toBe("3m ago");
    expect(quotaAge(1000, 1000 + 7200)).toBe("2h ago");
    const now = Math.floor(new Date(2026, 11, 10, 9, 0).getTime() / 1000);
    const later = Math.floor(new Date(2026, 11, 10, 14, 5).getTime() / 1000);
    const nextDay = Math.floor(new Date(2026, 11, 11, 14, 5).getTime() / 1000);
    expect(resetLabel(later, now, "en-GB")).toBe("14:05");
    expect(resetLabel(nextDay, now, "en-GB")).toBe("Fri 14:05");
  });

  it("prefers the active engine in the top bar and tolerates old daemons", () => {
    const s = stats([quota({ windows: [win("a", 61)] }), quota({ engine: "codex", windows: [win("b", 84)] })], 24);
    expect(topbarUtilization(s, "codex")).toBe(84);
    expect(topbarUtilization(s, "gemini")).toBe(24);
    expect(engineQuotas(stats(undefined))).toEqual([]);
    expect(topbarUtilization(stats(undefined, 12), "claude_code")).toBe(12);
  });
});
