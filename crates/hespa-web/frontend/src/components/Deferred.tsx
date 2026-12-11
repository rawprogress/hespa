import { Suspense, useState, type ReactNode } from "react";

/** Mounts a lazily loaded dialog the first time `when` is true and keeps it mounted, so
 * its chunk loads on first use and later close animations still run. */
export function MountWhen({ when, children }: { when: boolean; children: ReactNode }) {
  const [seen, setSeen] = useState(when);
  if (when && !seen) setSeen(true);
  if (!seen && !when) return null;
  return <Suspense fallback={null}>{children}</Suspense>;
}

/** Placeholder while a view's chunk loads. */
export function ViewFallback() {
  return (
    <div
      className="flex flex-1 items-center justify-center text-xs text-muted-foreground"
      role="status"
      aria-live="polite"
    >
      Loading…
    </div>
  );
}
