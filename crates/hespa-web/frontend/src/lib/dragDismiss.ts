// Touch drag-to-dismiss for sheets (bottom sheets and side sheets on touch screens). The
// sheet follows the finger toward its edge (damped the other way); a quick flick or a
// drag past a quarter of its size dismisses it, otherwise it springs back. Native touch
// listeners (non-passive) so a drag that starts at the top of scrolled content takes over
// instead of overscrolling.

import { useEffect, useRef, useSyncExternalStore } from "react";
import { motionToken } from "@/lib/motion";

export interface DragDismissOptions {
  /** "y": drag down to dismiss; "x-left" / "x-right": drag toward that edge. */
  direction: "y" | "x-left" | "x-right";
  enabled: boolean;
  onDismiss: () => void;
}

/** Velocity (px/ms) above which a flick dismisses regardless of distance. */
const FLICK = 0.11;

/**
 * True when the touched content can still scroll in the direction of the dismiss drag (it
 * scrolls first; the sheet only follows once that content is at its edge).
 */
function scrollsFirst(target: Element | null, root: HTMLElement, direction: DragDismissOptions["direction"]): boolean {
  for (let el = target as HTMLElement | null; el; el = el.parentElement) {
    const style = getComputedStyle(el);
    if (direction === "y") {
      const scrollable = style.overflowY === "auto" || style.overflowY === "scroll";
      if (scrollable && el.scrollTop > 0) return true;
    } else {
      const scrollable = style.overflowX === "auto" || style.overflowX === "scroll";
      if (scrollable && el.scrollWidth > el.clientWidth + 1) {
        if (direction === "x-right" && el.scrollLeft > 0) return true;
        if (direction === "x-left" && el.scrollLeft + el.clientWidth < el.scrollWidth - 1) return true;
      }
    }
    if (el === root) break;
  }
  return false;
}

/** `el` is the sheet element (state from a callback ref, so the gesture attaches once it mounts). */
export function useDragDismiss(el: HTMLElement | null, opts: DragDismissOptions): void {
  const latest = useRef(opts);
  useEffect(() => {
    latest.current = opts;
  });
  const { enabled } = opts;

  useEffect(() => {
    if (!el || !enabled) return;
    let start: { x: number; y: number; t: number } | null = null;
    let active = false;
    let offset = 0;

    const sign = () => (latest.current.direction === "x-left" ? -1 : 1);
    const vertical = () => latest.current.direction === "y";

    const onStart = (e: TouchEvent) => {
      if (e.touches.length !== 1) {
        start = null;
        return;
      }
      const target = e.target as Element | null;
      if (target?.closest("input, textarea, select, [contenteditable], [data-no-drag]")) {
        start = null;
        return;
      }
      if (scrollsFirst(target, el, latest.current.direction)) {
        start = null;
        return;
      }
      const t = e.touches[0];
      start = { x: t.clientX, y: t.clientY, t: performance.now() };
      active = false;
      offset = 0;
    };

    const onMove = (e: TouchEvent) => {
      if (!start) return;
      const t = e.touches[0];
      const dx = t.clientX - start.x;
      const dy = t.clientY - start.y;
      const main = vertical() ? dy : dx;
      const cross = vertical() ? dx : dy;
      if (!active) {
        if (Math.abs(main) < 6 && Math.abs(cross) < 6) return;
        // Only a drag toward the edge, mostly along the axis, takes over.
        if (main * sign() <= 0 || Math.abs(main) < Math.abs(cross) * 1.2) {
          start = null;
          return;
        }
        active = true;
        start = { x: t.clientX, y: t.clientY, t: performance.now() };
        el.style.transition = "none";
        return;
      }
      e.preventDefault();
      const toward = main * sign() > 0;
      offset = toward ? main : main * 0.15;
      el.style.transform = vertical() ? `translateY(${offset}px)` : `translateX(${offset}px)`;
    };

    const onEnd = () => {
      if (!start || !active) {
        start = null;
        return;
      }
      const distance = offset * sign();
      const velocity = distance / Math.max(1, performance.now() - start.t);
      const size = vertical() ? el.offsetHeight : el.offsetWidth;
      start = null;
      active = false;
      if (velocity > FLICK || distance > size / 4) {
        // Leave the transform in place: the exit animation continues from here.
        latest.current.onDismiss();
        return;
      }
      el.style.transition = `transform 380ms ${motionToken("--spring")}`;
      el.style.transform = "";
      const clear = () => {
        el.style.transition = "";
        el.removeEventListener("transitionend", clear);
      };
      el.addEventListener("transitionend", clear);
    };

    el.addEventListener("touchstart", onStart, { passive: true });
    el.addEventListener("touchmove", onMove, { passive: false });
    el.addEventListener("touchend", onEnd);
    el.addEventListener("touchcancel", onEnd);
    return () => {
      el.removeEventListener("touchstart", onStart);
      el.removeEventListener("touchmove", onMove);
      el.removeEventListener("touchend", onEnd);
      el.removeEventListener("touchcancel", onEnd);
      el.style.transform = "";
      el.style.transition = "";
    };
  }, [el, enabled]);
}

/** Phone-sized screen with touch (where dialogs render as bottom sheets). */
export const SHEET_QUERY = "(max-width: 639px)";

export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (cb) => {
      const mq = window.matchMedia?.(query);
      mq?.addEventListener("change", cb);
      return () => mq?.removeEventListener("change", cb);
    },
    () => Boolean(window.matchMedia?.(query).matches),
    () => false
  );
}
