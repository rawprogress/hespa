import { useChangeDirection } from "@/lib/motion";
import { cn } from "@/lib/utils";

/**
 * A number whose changed digits roll in like an odometer (up when it grows, down when it
 * shrinks). Unchanged digits stay put; nothing moves on first render.
 */
export function RollingNumber({ value, className }: { value: number; className?: string }) {
  const { key, dir } = useChangeDirection(value);
  const digits = String(value).split("");
  return (
    <span className={cn("hespa-roll tabular-nums", className)} aria-label={String(value)}>
      {digits.map((d, i) => {
        const fromRight = digits.length - i;
        return (
          <span key={`${fromRight}:${d}:${key > 0 ? "c" : "i"}`} aria-hidden data-roll={key > 0 ? (dir ?? undefined) : undefined}>
            {d}
          </span>
        );
      })}
    </span>
  );
}
