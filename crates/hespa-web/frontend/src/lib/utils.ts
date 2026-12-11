import { useEffect, useState } from "react";
import { clsx, type ClassValue } from "clsx";
import { extendTailwindMerge } from "tailwind-merge";

/** tailwind-merge that knows the design tokens added in `index.css` (`text-2xs` is a font
 * size, `text-signal` / `bg-success-soft` … are colors), so `cn()` never drops them. */
const twMerge = extendTailwindMerge({
  extend: {
    classGroups: {
      "font-size": [{ text: ["2xs"] }],
      shadow: [{ shadow: ["xs"] }],
    },
    theme: {
      color: [
        "signal",
        "signal-foreground",
        "signal-soft",
        "success",
        "success-soft",
        "warning",
        "warning-soft",
        "danger",
        "danger-soft",
        "subtle-foreground",
        "border-strong",
      ],
    },
  },
});

export function cn(...inputs: ClassValue[]): string {
  return twMerge(clsx(inputs));
}

const COARSE_QUERY = "(hover: none) and (pointer: coarse)";

/** True on touch-first devices (phones, tablets), where Enter should insert a newline. */
export function useCoarsePointer(): boolean {
  const [coarse, setCoarse] = useState(
    () => typeof window !== "undefined" && !!window.matchMedia?.(COARSE_QUERY).matches
  );
  useEffect(() => {
    const mq = window.matchMedia?.(COARSE_QUERY);
    if (!mq) return;
    const onChange = () => setCoarse(mq.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);
  return coarse;
}
