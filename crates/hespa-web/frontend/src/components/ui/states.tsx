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
        compact ? "gap-1.5 px-3 py-8" : "gap-2 px-4 py-16",
        className
      )}
    >
      <Icon aria-hidden className={cn("text-muted-foreground/60", compact ? "h-5 w-5" : "h-6 w-6")} />
      <p className="text-sm font-medium text-foreground">{title}</p>
      {hint && <p className="max-w-sm text-xs leading-relaxed text-muted-foreground">{hint}</p>}
      {action && <div className="mt-2 flex flex-wrap items-center justify-center gap-2">{action}</div>}
    </div>
  );
}

export function LoadingState({ label = "Loading…", className, compact }: StateProps & { label?: string }) {
  return (
    <div
      role="status"
      aria-live="polite"
      className={cn(
        "flex items-center justify-center gap-2 text-xs text-muted-foreground",
        compact ? "py-8" : "py-16",
        className
      )}
    >
      <Loader2 aria-hidden className="h-3.5 w-3.5 animate-spin" />
      {label}
    </div>
  );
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
        compact ? "gap-1.5 px-3 py-8" : "gap-2 px-4 py-16",
        className
      )}
    >
      <AlertTriangle aria-hidden className="h-5 w-5 text-destructive" />
      <p className="text-sm font-medium text-foreground">{title}</p>
      {detail && <p className="max-w-sm text-xs leading-relaxed text-muted-foreground">{detail}</p>}
      {action && <div className="mt-2 flex flex-wrap items-center justify-center gap-2">{action}</div>}
    </div>
  );
}
