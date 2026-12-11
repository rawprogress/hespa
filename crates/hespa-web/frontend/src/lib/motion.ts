// Motion helpers shared by components/motion/* and the shell. The vocabulary (keyframes,
// springs, durations) lives in index.css ("Motion kit"); these hooks only decide *when*.

import { useEffect, useRef, useState } from "react";

const REDUCED = "(prefers-reduced-motion: reduce)";

export function prefersReducedMotion(): boolean {
  return typeof window !== "undefined" && Boolean(window.matchMedia?.(REDUCED).matches);
}

/** A CSS motion token (e.g. `--spring`) for WAAPI, with a plain ease-out fallback. */
export function motionToken(name: string, fallback = "cubic-bezier(0.23, 1, 0.32, 1)"): string {
  if (typeof document === "undefined") return fallback;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || fallback;
}

/**
 * Keeps something mounted for `exitMs` after `show` turns false so it can animate out.
 * `state` is "open" while shown and "closed" during the exit.
 */
export function usePresence(show: boolean, exitMs: number): { mounted: boolean; state: "open" | "closed" } {
  const [mounted, setMounted] = useState(show);
  const [lastShow, setLastShow] = useState(show);
  if (show !== lastShow) {
    setLastShow(show);
    if (show) setMounted(true);
  }
  useEffect(() => {
    if (show) return;
    const t = window.setTimeout(() => setMounted(false), prefersReducedMotion() ? 0 : exitMs);
    return () => window.clearTimeout(t);
  }, [show, exitMs]);
  return { mounted: show || mounted, state: show ? "open" : "closed" };
}

/**
 * True for a value that changed after the first render (e.g. a count that went up), so an
 * effect plays on change but not on mount. Returns the change direction.
 */
export function useChangeDirection(value: number): { key: number; dir: "up" | "down" | null } {
  const prev = useRef(value);
  const [state, setState] = useState<{ key: number; dir: "up" | "down" | null }>({ key: 0, dir: null });
  useEffect(() => {
    if (value === prev.current) return;
    const dir = value > prev.current ? "up" : "down";
    prev.current = value;
    setState((s) => ({ key: s.key + 1, dir }));
  }, [value]);
  return state;
}

/**
 * FLIP for a horizontal reflow: the element slides from its previous centre (layout
 * coordinates, see `layoutCenterX`) to where it is now (transform only).
 */
export function flipX(el: HTMLElement, beforeCenter: number, opts?: { duration?: number; easing?: string }): void {
  if (prefersReducedMotion() || typeof el.animate !== "function") return;
  const dx = beforeCenter - layoutCenterX(el);
  if (Math.abs(dx) < 1) return;
  el.animate([{ transform: `translateX(${dx}px)` }, { transform: "translateX(0)" }], {
    duration: opts?.duration ?? 340,
    easing: opts?.easing ?? motionToken("--spring-panel"),
  });
}

/** Horizontal centre from layout (ignores running transforms). */
export function layoutCenterX(el: HTMLElement): number {
  return el.offsetLeft + el.offsetWidth / 2;
}

/** FLIP for a set of keyed siblings (list reflow): each moves from its old box to its new one. */
export function flipList(
  container: HTMLElement,
  before: Map<string, DOMRect>,
  selector = "[data-flip-key]"
): void {
  if (prefersReducedMotion()) return;
  const easing = motionToken("--spring");
  for (const el of Array.from(container.querySelectorAll<HTMLElement>(selector))) {
    const key = el.dataset.flipKey;
    const old = key ? before.get(key) : undefined;
    if (!old || typeof el.animate !== "function") continue;
    const now = el.getBoundingClientRect();
    const dx = old.left - now.left;
    const dy = old.top - now.top;
    if (Math.abs(dx) < 1 && Math.abs(dy) < 1) continue;
    el.animate([{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "translate(0, 0)" }], {
      duration: 380,
      easing,
    });
  }
}

export function measureList(container: HTMLElement, selector = "[data-flip-key]"): Map<string, DOMRect> {
  const out = new Map<string, DOMRect>();
  for (const el of Array.from(container.querySelectorAll<HTMLElement>(selector))) {
    const key = el.dataset.flipKey;
    if (key) out.set(key, el.getBoundingClientRect());
  }
  return out;
}

/** Runs a DOM update inside a View Transition (cross-fade) where supported. */
export function withViewTransition(update: () => void): void {
  const doc = document as Document & { startViewTransition?: (cb: () => void) => unknown };
  if (prefersReducedMotion() || typeof doc.startViewTransition !== "function") {
    update();
    return;
  }
  doc.startViewTransition(update);
}

export interface ExitEntry<T> {
  key: string;
  item: T;
  leaving: boolean;
}

/**
 * A list that keeps removed items around for `exitMs`, flagged `leaving`, at the position
 * they had, so they can animate out while their siblings close the gap.
 */
export function useExitList<T>(items: T[], getKey: (item: T) => string, exitMs: number): ExitEntry<T>[] {
  // Compared by keys, so callers may pass a fresh array every render.
  const sig = items.map(getKey).join("\u0000");
  const [prev, setPrev] = useState<{ sig: string; items: T[] }>({ sig, items });
  const [leaving, setLeaving] = useState<{ key: string; item: T; index: number }[]>([]);
  if (prev.sig !== sig) {
    setPrev({ sig, items });
    const keys = new Set(items.map(getKey));
    const gone = prev.items
      .map((item, index) => ({ key: getKey(item), item, index }))
      .filter((g) => !keys.has(g.key));
    if (gone.length && !prefersReducedMotion()) {
      setLeaving((l) => [...l.filter((x) => !keys.has(x.key)), ...gone]);
    } else if (leaving.some((x) => keys.has(x.key))) {
      setLeaving((l) => l.filter((x) => !keys.has(x.key)));
    }
  }
  useEffect(() => {
    if (leaving.length === 0) return;
    const t = window.setTimeout(() => setLeaving([]), exitMs);
    return () => window.clearTimeout(t);
  }, [leaving, exitMs]);

  const out: ExitEntry<T>[] = items.map((item) => ({ key: getKey(item), item, leaving: false }));
  for (const g of [...leaving].sort((a, b) => a.index - b.index)) {
    if (out.some((e) => e.key === g.key)) continue;
    out.splice(Math.min(g.index, out.length), 0, { key: g.key, item: g.item, leaving: true });
  }
  return out;
}
