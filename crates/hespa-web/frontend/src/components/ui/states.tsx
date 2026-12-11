import * as React from "react";
import { AlertTriangle, Inbox, Loader2, type LucideIcon } from "lucide-react";
import { cn } from "@/lib/utils";

/**
 * Shared empty / loading / error placeholders so every view looks the same while it
 * has nothing to show. Use `compact` inside narrow panes (lists, table bodies).
 */

type StateProps = {
  className?: string;
  compact?: boolean;
};

export function EmptyState({
  icon: Icon = Inbox,
  title,
  hint,
  action,
  className,
  compact,
}: StateProps & {
  icon?: LucideIcon;
  title: string;
  hint?: React.ReactNode;
  action?: React.ReactNode;
}) {
  return (
    <div
      data-testid="empty-state"
      className={cn(
        "flex flex-col items-center text-center",
        compact ? "gap-1.5 px-3 py-8" : "gap-2 px-4 py-20",
        className
      )}
    >
      {compact ? (
        <Icon aria-hidden className="hespa-float mb-1 h-5 w-5 text-subtle-foreground" />
      ) : (
        <span
          aria-hidden
          className="mb-2 grid h-11 w-11 place-items-center rounded-xl border border-border bg-card text-muted-foreground shadow-xs"
        >
          <Icon className="h-5 w-5" />
        </span>
      )}
      <p className={cn("font-medium text-foreground", compact ? "text-sm" : "text-base")}>{title}</p>
      {hint && <p className="max-w-sm text-sm text-pretty text-muted-foreground">{hint}</p>}
      {action && <div className="mt-3 flex flex-wrap items-center justify-center gap-2">{action}</div>}
    </div>
  );
}

/**
 * Loading placeholder: skeleton rows (the shape of a list) with a screen-reader label.
 * `compact` keeps the old single-line spinner for tight spots.
 */
export function LoadingState({
  label = "Loading…",
  className,
  compact,
  rows = 3,
}: StateProps & { label?: string; rows?: number }) {
  if (compact) {
    return (
      <div
        role="status"
        aria-live="polite"
        className={cn("flex items-center justify-center gap-2 py-8 text-xs text-muted-foreground", className)}
      >
        <Loader2 aria-hidden className="h-3.5 w-3.5 animate-spin" />
        {label}
      </div>
    );
  }
  return (
    <div role="status" aria-live="polite" className={cn("mx-auto w-full max-w-3xl space-y-2.5 px-4 py-6", className)}>
      <span className="sr-only">{label}</span>
      {Array.from({ length: rows }, (_, i) => (
        <SkeletonRow key={i} wide={i % 2 === 0} />
      ))}
    </div>
  );
}

/** One list-row-shaped skeleton (title + meta line). */
export function SkeletonRow({ wide = true, className }: { wide?: boolean; className?: string }) {
  return (
    <div aria-hidden className={cn("rounded-lg border border-border bg-card p-3.5", className)}>
      <div className={cn("hespa-skeleton h-3.5", wide ? "w-2/5" : "w-1/3")} />
      <div className={cn("hespa-skeleton mt-2.5 h-3", wide ? "w-4/5" : "w-3/5")} />
    </div>
  );
}

export function Skeleton({ className }: { className?: string }) {
  return <div aria-hidden className={cn("hespa-skeleton h-3.5", className)} />;
}

export function ErrorState({
  title,
  detail,
  action,
  className,
  compact,
}: StateProps & { title: string; detail?: React.ReactNode; action?: React.ReactNode }) {
  return (
    <div
      role="alert"
      className={cn(
        "flex flex-col items-center text-center",
        compact ? "gap-1.5 px-3 py-8" : "gap-2 px-4 py-20",
        className
      )}
    >
      <span
        aria-hidden
        className={cn(
          "grid place-items-center rounded-xl bg-danger-soft text-destructive",
          compact ? "mb-1 h-8 w-8" : "mb-2 h-11 w-11"
        )}
      >
        <AlertTriangle className="h-5 w-5" />
      </span>
      <p className={cn("font-medium text-foreground", compact ? "text-sm" : "text-base")}>{title}</p>
      {detail && <p className="max-w-sm text-sm text-pretty text-muted-foreground">{detail}</p>}
      {action && <div className="mt-3 flex flex-wrap items-center justify-center gap-2">{action}</div>}
    </div>
  );
}
