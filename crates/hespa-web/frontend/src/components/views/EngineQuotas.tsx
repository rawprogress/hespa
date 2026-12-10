import { AlertTriangle } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { engineDisplayName } from "@/lib/format";
import {
  engineStatusLabel,
  quotaAge,
  resetLabel,
  windowTone,
  type QuotaTone,
} from "@/lib/quota";
import type { EngineQuota, QuotaWindow } from "@/lib/types";
import { cn } from "@/lib/utils";

const BAR_TONE: Record<QuotaTone, string> = {
  ok: "bg-sky-500",
  near: "bg-amber-500",
  limited: "bg-destructive",
  muted: "bg-muted-foreground/40",
};

const STATUS_VARIANT = {
  ok: "success",
  near: "warning",
  limited: "destructive",
  unknown: "secondary",
} as const;

function WindowRow({ w, throttlePct, now }: { w: QuotaWindow; throttlePct: number; now: number }) {
  const tone = windowTone(w, throttlePct);
  const used = w.used_pct == null ? null : Math.max(0, Math.min(100, w.used_pct));
  let tail = "";
  if (w.stale) tail = "reset since observed";
  else if (w.resets_at != null) tail = `resets ${resetLabel(w.resets_at, now)}`;
  if (w.limited && !w.stale) tail = tail ? `limit reached · ${tail}` : "limit reached";
  return (
    <div className="space-y-1">
      <div className="flex items-baseline justify-between gap-2 text-xs">
        <span className="min-w-0 truncate text-foreground" title={w.label}>
          {w.label}
        </span>
        <span
          className={cn(
            "shrink-0 font-mono tabular-nums",
            tone === "limited" ? "text-destructive" : tone === "near" ? "text-amber-600 dark:text-amber-400" : "text-muted-foreground"
          )}
        >
          {used == null ? "n/a" : `${Math.round(used)}%`}
        </span>
      </div>
      <div
        className="relative h-1.5 w-full overflow-hidden rounded-full bg-secondary"
        role="meter"
        aria-label={`${w.label} used`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={used ?? undefined}
      >
        {used != null && (
          <div className={cn("h-full rounded-full transition-all", BAR_TONE[tone])} style={{ width: `${used}%` }} />
        )}
        <div
          title={`Throttle threshold: ${Math.round(throttlePct)}%`}
          className="absolute bottom-0 top-0 w-0.5 bg-foreground/50"
          style={{ left: `${Math.max(0, Math.min(100, throttlePct))}%` }}
        />
      </div>
      {tail && <div className="font-mono text-[11px] text-muted-foreground tabular-nums">{tail}</div>}
    </div>
  );
}

export function EngineQuotaCard({
  quota,
  throttlePct,
  now,
}: {
  quota: EngineQuota;
  throttlePct: number;
  now: number;
}) {
  const statusVariant = quota.reported ? STATUS_VARIANT[quota.status] : "outline";
  return (
    <div className="rounded-xl border border-border bg-card p-4 space-y-3" data-testid={`engine-quota-${quota.engine}`}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate text-sm font-semibold text-foreground">{engineDisplayName(quota.engine)}</span>
          {quota.account && <Badge variant="outline">{quota.account}</Badge>}
        </div>
        <Badge variant={statusVariant}>{engineStatusLabel(quota)}</Badge>
      </div>
      {quota.observed_at != null && (
        <div className={cn("font-mono text-[11px] tabular-nums", quota.stale ? "text-amber-600 dark:text-amber-400" : "text-muted-foreground")}>
          observed {quotaAge(quota.observed_at, now)}
          {quota.stale ? " · stale" : ""}
        </div>
      )}
      {quota.error && (
        <div className="flex items-start gap-1.5 text-xs text-destructive">
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span className="min-w-0 break-words">Refresh failed: {quota.error}</span>
        </div>
      )}
      {!quota.reported ? (
        <p className="text-xs text-muted-foreground">
          This engine has no official way to report its usage limits.
        </p>
      ) : quota.windows.length === 0 ? (
        !quota.error && (
          <p className="text-xs text-muted-foreground">
            {quota.can_refresh
              ? "Nothing observed yet. Use Refresh to fetch the current limits."
              : "Nothing observed yet. Limits are reported during turns."}
          </p>
        )
      ) : (
        <div className="space-y-3">
          {quota.windows.map((w) => (
            <WindowRow key={w.key} w={w} throttlePct={throttlePct} now={now} />
          ))}
        </div>
      )}
    </div>
  );
}
