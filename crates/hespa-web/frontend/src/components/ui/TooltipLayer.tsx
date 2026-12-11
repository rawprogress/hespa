import { useEffect, useRef } from "react";

/** Hover delay before the first tooltip; later ones within the group window show at once. */
const OPEN_DELAY_MS = 500;
const GROUP_WINDOW_MS = 400;
const GAP = 6;
const EDGE = 8;

/**
 * One app-wide tooltip for every element with `data-tip` (optional `data-tip-kbd` for a
 * shortcut, `data-tip-side="top"` to prefer above). Mouse hover after a short delay, or
 * keyboard focus; never on touch. It scales and fades in from the side of its trigger;
 * moving on to a neighbour within the group window swaps instantly (no delay, no
 * animation), like native toolbars. While shown, the trigger is described by it.
 */
export function TooltipLayer() {
  const ref = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const tip = ref.current;
    if (!tip) return;
    const label = tip.firstElementChild as HTMLElement;
    const kbd = tip.lastElementChild as HTMLElement;
    let target: HTMLElement | null = null;
    let openTimer = 0;
    let lastHidden = -Infinity;
    let suppressed: HTMLElement | null = null;
    let watcher: MutationObserver | null = null;

    const place = (el: HTMLElement) => {
      const r = el.getBoundingClientRect();
      const w = tip.offsetWidth;
      const h = tip.offsetHeight;
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      let side = el.dataset.tipSide === "top" ? "top" : "bottom";
      if (side === "bottom" && r.bottom + GAP + h > vh - EDGE) side = "top";
      else if (side === "top" && r.top - GAP - h < EDGE) side = "bottom";
      const x = Math.max(EDGE, Math.min(vw - w - EDGE, r.left + r.width / 2 - w / 2));
      const y = side === "bottom" ? r.bottom + GAP : r.top - GAP - h;
      tip.style.left = `${Math.round(x)}px`;
      tip.style.top = `${Math.round(y)}px`;
      tip.style.transformOrigin = `${Math.round(r.left + r.width / 2 - x)}px ${side === "bottom" ? 0 : h}px`;
      tip.dataset.side = side;
    };

    const fill = (el: HTMLElement) => {
      label.textContent = el.dataset.tip ?? "";
      const k = el.dataset.tipKbd;
      kbd.textContent = k ?? "";
      kbd.hidden = !k;
    };

    const show = (el: HTMLElement, instant: boolean) => {
      if (!el.isConnected || !el.dataset.tip) return;
      if (target && target !== el) target.removeAttribute("aria-describedby");
      target = el;
      fill(el);
      if (instant) tip.dataset.instant = "";
      else delete tip.dataset.instant;
      // Measure in place but invisible, then open.
      tip.dataset.measure = "";
      place(el);
      delete tip.dataset.measure;
      tip.dataset.open = "";
      if (!el.hasAttribute("aria-describedby")) el.setAttribute("aria-describedby", tip.id);
      watcher?.disconnect();
      watcher = new MutationObserver(() => {
        if (target !== el) return;
        if (!el.dataset.tip) hide();
        else {
          fill(el);
          place(el);
        }
      });
      watcher.observe(el, { attributes: true, attributeFilter: ["data-tip", "data-tip-kbd"] });
    };

    const hide = () => {
      window.clearTimeout(openTimer);
      if (!target) return;
      if (target.getAttribute("aria-describedby") === tip.id) target.removeAttribute("aria-describedby");
      target = null;
      watcher?.disconnect();
      watcher = null;
      delete tip.dataset.open;
      lastHidden = performance.now();
    };

    const request = (el: HTMLElement) => {
      window.clearTimeout(openTimer);
      const grouped = target !== null || performance.now() - lastHidden < GROUP_WINDOW_MS;
      if (grouped) show(el, true);
      else openTimer = window.setTimeout(() => show(el, false), OPEN_DELAY_MS);
    };

    const onOver = (e: PointerEvent) => {
      if (e.pointerType !== "mouse") return;
      const el = (e.target as Element | null)?.closest<HTMLElement>("[data-tip]") ?? null;
      if (el && el === suppressed) return;
      suppressed = null;
      if (el === target) return;
      if (!el) {
        if (target) hide();
        else window.clearTimeout(openTimer);
        return;
      }
      request(el);
    };
    const onLeaveDoc = (e: PointerEvent) => {
      if (!e.relatedTarget) hide();
    };
    const onDown = () => {
      // A click dismisses the tooltip until the pointer moves to another trigger.
      suppressed = target ?? suppressed;
      hide();
    };
    const onFocus = (e: FocusEvent) => {
      const t = e.target as HTMLElement | null;
      if (!t?.matches?.(":focus-visible")) return;
      const el = t.closest<HTMLElement>("[data-tip]");
      if (el) request(el);
    };
    const onBlur = () => hide();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && target) hide();
    };
    const onScroll = () => {
      if (target) hide();
    };

    document.addEventListener("pointerover", onOver);
    document.addEventListener("pointerout", onLeaveDoc);
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("focusin", onFocus);
    document.addEventListener("focusout", onBlur);
    document.addEventListener("keydown", onKey, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("blur", hide);
    return () => {
      hide();
      document.removeEventListener("pointerover", onOver);
      document.removeEventListener("pointerout", onLeaveDoc);
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("focusin", onFocus);
      document.removeEventListener("focusout", onBlur);
      document.removeEventListener("keydown", onKey, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("blur", hide);
    };
  }, []);

  return (
    <div ref={ref} id="hespa-tooltip" role="tooltip" className="hespa-tooltip">
      <span />
      <kbd hidden />
    </div>
  );
}
