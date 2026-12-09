import { useEffect, useState } from "react";
import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";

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
