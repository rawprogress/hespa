import type { CSSProperties } from "react";
import { monogram, nameHue } from "@/lib/avatar";
import { cn } from "@/lib/utils";

/**
 * Monogram avatar for a bot: a rounded tile tinted (low chroma) from the name, with a ringed
 * status badge while it is running or waiting on you.
 */
export function BotAvatar({
  name,
  status,
  className,
}: {
  name: string;
  status?: "running" | "waiting" | null;
  className?: string;
}) {
  return (
    <span
      aria-hidden
      style={{ "--h": nameHue(name) } as CSSProperties}
      className={cn(
        "relative inline-grid h-6 w-6 shrink-0 rounded-[7px] text-[10px] font-semibold tracking-tight select-none",
        className
      )}
    >
      {status === "running" && (
        // A slowly turning light around the tile while the bot works.
        <span aria-hidden className="pointer-events-none absolute -inset-[2px] overflow-hidden rounded-[inherit]">
          <span className="hespa-orbit absolute -inset-1/2 bg-[conic-gradient(from_0deg,transparent_0deg,var(--signal)_70deg,transparent_140deg)]" />
        </span>
      )}
      <span className="absolute inset-0 grid place-items-center rounded-[inherit] bg-[oklch(0.93_0.03_var(--h))] text-[oklch(0.4_0.07_var(--h))] dark:bg-[oklch(0.3_0.035_var(--h))] dark:text-[oklch(0.88_0.05_var(--h))]">
        {monogram(name)}
      </span>
      {status && (
        <span
          className={cn(
            "absolute -right-0.5 -bottom-0.5 h-2 w-2 rounded-full ring-2 ring-popover transition-colors duration-300",
            status === "waiting" ? "bg-warning" : "hespa-live-dot bg-signal"
          )}
        />
      )}
    </span>
  );
}
