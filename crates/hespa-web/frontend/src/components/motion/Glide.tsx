import { useEffect, useRef, type RefObject } from "react";
import { cn } from "@/lib/utils";

/**
 * A highlight that glides between items of a list instead of snapping. Place it as the
 * first child of a `relative` container (the scroll container when the list scrolls).
 *
 * - `mode="hover"`: follows the hovered (or keyboard-focused) item; fades out on leave.
 * - `mode="active"`: sits on the item matching `active` (e.g. the current thread).
 */
export function Glide({
  containerRef,
  mode,
  item = "[data-glide]",
  active = "[data-glide][data-active]",
  className,
}: {
  containerRef: RefObject<HTMLElement | null>;
  mode: "hover" | "active";
  item?: string;
  active?: string;
  className?: string;
}) {
  const ref = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const container = containerRef.current;
    const glide = ref.current;
    if (!container || !glide) return;
    let visible = false;

    const place = (el: HTMLElement | null) => {
      if (!el || el.offsetParent === null) {
        visible = false;
        delete glide.dataset.visible;
        return;
      }
      const c = container.getBoundingClientRect();
      const r = el.getBoundingClientRect();
      const x = r.left - c.left + container.scrollLeft;
      const y = r.top - c.top + container.scrollTop;
      // Appearing from nothing: jump into place, then glide from there on.
      if (!visible) glide.dataset.instant = "";
      glide.style.transform = `translate(${x}px, ${y}px)`;
      glide.style.width = `${r.width}px`;
      glide.style.height = `${r.height}px`;
      glide.dataset.visible = "";
      if (!visible) {
        visible = true;
        window.requestAnimationFrame(() => delete glide.dataset.instant);
      }
    };

    if (mode === "hover") {
      const over = (e: PointerEvent) => {
        if (e.pointerType !== "mouse") return;
        const el = (e.target as Element | null)?.closest<HTMLElement>(item);
        if (el && container.contains(el)) place(el);
        else place(null);
      };
      const leave = () => place(null);
      const focus = (e: FocusEvent) => {
        const t = e.target as HTMLElement | null;
        if (!t?.matches(":focus-visible")) return;
        const el = t.closest<HTMLElement>(item);
        if (el && container.contains(el)) place(el);
      };
      const blur = () => place(null);
      container.addEventListener("pointerover", over);
      container.addEventListener("pointerleave", leave);
      container.addEventListener("focusin", focus);
      container.addEventListener("focusout", blur);
      return () => {
        container.removeEventListener("pointerover", over);
        container.removeEventListener("pointerleave", leave);
        container.removeEventListener("focusin", focus);
        container.removeEventListener("focusout", blur);
      };
    }

    let frame = 0;
    const update = () => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => place(container.querySelector<HTMLElement>(active)));
    };
    update();
    const mo = new MutationObserver(update);
    mo.observe(container, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["data-active", "aria-selected", "aria-current", "data-state"],
    });
    const ro = new ResizeObserver(update);
    ro.observe(container);
    container.addEventListener("transitionend", update);
    window.addEventListener("resize", update);
    return () => {
      window.cancelAnimationFrame(frame);
      mo.disconnect();
      ro.disconnect();
      container.removeEventListener("transitionend", update);
      window.removeEventListener("resize", update);
    };
  }, [containerRef, mode, item, active]);

  // Behind the rows: the container must be a stacking context (`isolate`).
  return <div ref={ref} aria-hidden className={cn("hespa-glide -z-10", className)} />;
}
