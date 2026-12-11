import { Suspense, useState, type ReactNode } from "react";

/** Mounts a lazily loaded dialog the first time `when` is true and keeps it mounted, so
 * its chunk loads on first use and later close animations still run. */
export function MountWhen({ when, children }: { when: boolean; children: ReactNode }) {
  const [seen, setSeen] = useState(when);
  if (when && !seen) setSeen(true);
  if (!seen && !when) return null;
  return <Suspense fallback={null}>{children}</Suspense>;
}

/** Placeholder while a view's chunk loads: the shape of a view (toolbar + rows). */
export function ViewFallback() {
  return (
    <div className="flex min-h-0 flex-1 flex-col" role="status" aria-live="polite">
      <span className="sr-only">Loading…</span>
      <div aria-hidden className="flex h-12 shrink-0 items-center gap-2 border-b border-border px-4">
        <div className="hespa-skeleton h-6 w-28" />
        <div className="hespa-skeleton ml-auto h-6 w-20" />
      </div>
      <div aria-hidden className="mx-auto w-full max-w-3xl space-y-2.5 px-4 py-6">
        {[0, 1, 2].map((i) => (
          <div key={i} className="rounded-lg border border-border bg-card p-3.5">
            <div className={i % 2 ? "hespa-skeleton h-3.5 w-1/3" : "hespa-skeleton h-3.5 w-2/5"} />
            <div className={i % 2 ? "hespa-skeleton mt-2.5 h-3 w-3/5" : "hespa-skeleton mt-2.5 h-3 w-4/5"} />
          </div>
        ))}
      </div>
    </div>
  );
}
