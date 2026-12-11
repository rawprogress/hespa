import { useEffect, useState, type ReactNode } from "react";
import { usePresence } from "@/lib/motion";
import { cn } from "@/lib/utils";

/**
 * Animated expand / collapse (height via grid rows, plus a fade). Content mounts when it
 * opens and unmounts after it has closed, so closed sections cost nothing.
 */
export function Collapsible({
  open,
  children,
  className,
  innerClassName,
}: {
  open: boolean;
  children: ReactNode;
  className?: string;
  innerClassName?: string;
}) {
  const { mounted } = usePresence(open, 260);
  // Mounted open (first render): no animation. Opened later: one frame closed, then open.
  const [shown, setShown] = useState(open);
  useEffect(() => {
    if (!open) {
      setShown(false);
      return;
    }
    let r2 = 0;
    const r1 = window.requestAnimationFrame(() => {
      r2 = window.requestAnimationFrame(() => setShown(true));
    });
    return () => {
      window.cancelAnimationFrame(r1);
      window.cancelAnimationFrame(r2);
    };
  }, [open]);
  if (!mounted) return null;
  return (
    <div className={cn("hespa-collapsible", className)} data-open={shown || undefined} inert={!open || undefined}>
      <div className={innerClassName}>{children}</div>
    </div>
  );
}
