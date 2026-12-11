// Floating edge panels (see lib/panels.ts for the model). A panel opens on hover intent over
// its top-bar trigger, on click, or with ⌘B / ⌘I, floats over the chat with a scrim behind
// it, and closes on Esc, a click on the scrim, or when the pointer leaves a hover peek.
// Pinned, it docks beside the chat (no scrim) and can be resized by dragging its inner edge.
// On phones panels are full-height sheets opened from the top bar or an edge swipe.

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { Maximize2, Minimize2, Pin, PinOff, X } from "lucide-react";
import {
  AREA_MIN_WIDTH,
  HOVER_CLOSE_MS,
  HOVER_OPEN_MS,
  PANEL_HOVER_QUERY,
  PANEL_MIN_WIDTH,
  PANEL_MOBILE_QUERY,
  PANELS_STORAGE_KEY,
  PanelsContext,
  clampPanelWidth,
  defaultPanelWidth,
  expandedPanelWidth,
  overlayAbovePanels,
  panelId,
  parsePersistedPanels,
  usePanels,
  type OpenMode,
  type PanelsApi,
  type Side,
  type WidthKey,
} from "@/lib/panels";
import { flipX, layoutCenterX } from "@/lib/motion";
import { isEditableTarget, isMacPlatform, matchShortcut } from "@/lib/shortcuts";
import { cn } from "@/lib/utils";

const SIDES: Side[] = ["left", "right"];
const other = (side: Side): Side => (side === "left" ? "right" : "left");

function useMedia(query: string): boolean {
  const [matches, setMatches] = useState(() =>
    typeof window === "undefined" || !window.matchMedia ? false : window.matchMedia(query).matches
  );
  useEffect(() => {
    if (!window.matchMedia) return;
    const mq = window.matchMedia(query);
    const on = () => setMatches(mq.matches);
    on();
    mq.addEventListener("change", on);
    return () => mq.removeEventListener("change", on);
  }, [query]);
  return matches;
}

function useViewportWidth(): number {
  const [w, setW] = useState(() => (typeof window === "undefined" ? 1280 : window.innerWidth));
  useEffect(() => {
    const on = () => setW(window.innerWidth);
    window.addEventListener("resize", on);
    return () => window.removeEventListener("resize", on);
  }, []);
  return w;
}

function loadLayout() {
  try {
    return parsePersistedPanels(window.localStorage.getItem(PANELS_STORAGE_KEY));
  } catch {
    return parsePersistedPanels(null);
  }
}

interface ProviderProps {
  /** Whether each panel is open; the owner decides (navigating closes the left panel, an
   * open workspace area keeps the right one open). */
  open: Record<Side, boolean>;
  onOpenChange: (side: Side, open: boolean) => void;
  /** The right panel shows a workspace area instead of the session inspector. */
  rightArea: string | null;
  /** Areas that open expanded (wide boards). */
  wideArea: boolean;
  children: ReactNode;
}

export function PanelsProvider({ open, onOpenChange, rightArea, wideArea, children }: ProviderProps) {
  const isMobile = useMedia(PANEL_MOBILE_QUERY);
  const canHover = useMedia(PANEL_HOVER_QUERY);
  const viewport = useViewportWidth();
  const [initial] = useState(loadLayout);
  const [modes, setModes] = useState<Record<Side, OpenMode>>({ left: "sticky", right: "sticky" });
  const [pinned, setPinnedState] = useState<Record<Side, boolean>>({
    left: initial.left.pinned,
    right: initial.right.pinned,
  });
  const [rawWidths, setRawWidths] = useState<Record<WidthKey, number | null>>({
    left: initial.left.width,
    right: initial.right.width,
    area: initial.area,
  });
  const [expanded, setExpanded] = useState(wideArea);
  const [lastArea, setLastArea] = useState(rightArea);
  if (lastArea !== rightArea) {
    // A different area opens at its preferred size.
    setLastArea(rightArea);
    setExpanded(wideArea);
  }

  const widths = useMemo<Record<WidthKey, number>>(() => {
    const pick = (k: WidthKey) => clampPanelWidth(k, rawWidths[k] ?? defaultPanelWidth(k, viewport), viewport);
    return { left: pick("left"), right: pick("right"), area: pick("area") };
  }, [rawWidths, viewport]);

  useEffect(() => {
    try {
      window.localStorage.setItem(
        PANELS_STORAGE_KEY,
        JSON.stringify({
          left: { pinned: pinned.left, width: rawWidths.left },
          right: { pinned: pinned.right, width: rawWidths.right },
          area: rawWidths.area,
        })
      );
    } catch {
      // Storage unavailable (private mode): the layout just is not remembered.
    }
  }, [pinned, rawWidths]);

  const docked = useMemo<Record<Side, boolean>>(
    () => ({ left: pinned.left && !isMobile, right: pinned.right && !isMobile }),
    [pinned, isMobile]
  );
  const mode = useMemo<Record<Side, OpenMode | null>>(
    () => ({
      left: open.left && !docked.left ? modes.left : null,
      right: open.right && !docked.right ? modes.right : null,
    }),
    [open, docked, modes]
  );

  // The chat (#hespa-main) glides into its new place when a panel docks, undocks or changes
  // size between inspector and area, instead of jumping.
  const mainCenter = useRef<number | null>(null);
  const rightIsArea = rightArea !== null;
  useLayoutEffect(() => {
    const main = document.getElementById("hespa-main");
    if (main && mainCenter.current !== null) flipX(main, mainCenter.current);
  }, [docked.left, docked.right, rightIsArea, expanded]);
  useLayoutEffect(() => {
    const main = document.getElementById("hespa-main");
    if (main) mainCenter.current = layoutCenterX(main);
  });

  // Latest values for timers and global listeners.
  const live = useRef({ open, mode, docked, isMobile, canHover, onOpenChange });
  live.current = { open, mode, docked, isMobile, canHover, onOpenChange };
  const timers = useRef<Record<Side, number | undefined>>({ left: undefined, right: undefined });
  const leftTrigger = useRef<HTMLButtonElement | null>(null);
  const rightTrigger = useRef<HTMLButtonElement | null>(null);

  const clearTimer = useCallback((side: Side) => {
    window.clearTimeout(timers.current[side]);
    timers.current[side] = undefined;
  }, []);

  const openPanel = useCallback(
    (side: Side, m: OpenMode = "sticky") => {
      clearTimer(side);
      const l = live.current;
      if (l.docked[side]) return;
      setModes((prev) => (prev[side] === m ? prev : { ...prev, [side]: m }));
      // One floating panel at a time; a docked one on the other side stays.
      const o = other(side);
      if (l.mode[o]) l.onOpenChange(o, false);
      if (!l.open[side]) l.onOpenChange(side, true);
    },
    [clearTimer]
  );

  const closePanel = useCallback(
    (side: Side) => {
      clearTimer(side);
      if (live.current.open[side]) live.current.onOpenChange(side, false);
    },
    [clearTimer]
  );

  const setPinned = useCallback(
    (side: Side, value: boolean) => {
      clearTimer(side);
      setPinnedState((prev) => ({ ...prev, [side]: value }));
      if (!value) {
        // Unpinning keeps the panel up, floating, until it is dismissed.
        setModes((prev) => ({ ...prev, [side]: "sticky" }));
        if (!live.current.open[side]) live.current.onOpenChange(side, true);
      }
    },
    [clearTimer]
  );

  const toggle = useCallback(
    (side: Side) => {
      const l = live.current;
      if (l.docked[side]) {
        setPinnedState((prev) => ({ ...prev, [side]: false }));
        if (l.open[side]) l.onOpenChange(side, false);
        return;
      }
      if (l.mode[side] === "sticky") closePanel(side);
      else openPanel(side, "sticky");
    },
    [openPanel, closePanel]
  );

  const hoverEnter = useCallback(
    (side: Side) => {
      const l = live.current;
      if (!l.canHover || l.isMobile || l.docked[side]) return;
      clearTimer(side);
      if (l.mode[side]) return;
      timers.current[side] = window.setTimeout(() => openPanel(side, "hover"), HOVER_OPEN_MS);
    },
    [clearTimer, openPanel]
  );

  const hoverLeave = useCallback(
    (side: Side) => {
      clearTimer(side);
      if (live.current.mode[side] !== "hover") {
        return;
      }
      timers.current[side] = window.setTimeout(() => {
        if (live.current.mode[side] !== "hover") return;
        const panel = document.getElementById(panelId(side));
        // Stay while the panel has focus or one of its menus is open.
        const keep =
          panel &&
          (panel.contains(document.activeElement) ||
            panel.querySelector('[aria-haspopup][aria-expanded="true"], [data-keep-open]'));
        if (!keep) live.current.onOpenChange(side, false);
      }, HOVER_CLOSE_MS);
    },
    [clearTimer]
  );

  const setWidth = useCallback(
    (key: WidthKey, width: number) => {
      setRawWidths((prev) => ({ ...prev, [key]: clampPanelWidth(key, width, window.innerWidth) }));
    },
    []
  );
  const resetWidth = useCallback((key: WidthKey) => {
    setRawWidths((prev) => ({ ...prev, [key]: null }));
  }, []);

  const triggerRef = useCallback(
    (side: Side): RefObject<HTMLButtonElement | null> => (side === "left" ? leftTrigger : rightTrigger),
    []
  );

  useEffect(
    () => () => {
      window.clearTimeout(timers.current.left);
      window.clearTimeout(timers.current.right);
    },
    []
  );

  // ⌘B / ⌘[ and ⌘I / ⌘] toggle the panels; Esc closes a floating one.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      if (e.key === "Escape") {
        if (overlayAbovePanels()) return;
        for (const side of SIDES) {
          if (live.current.mode[side]) {
            e.preventDefault();
            closePanel(side);
          }
        }
        return;
      }
      const action = matchShortcut(e, isEditableTarget(e.target));
      if (action?.type !== "panel" || overlayAbovePanels()) return;
      e.preventDefault();
      toggle(action.side);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [closePanel, toggle]);

  // Phones: a swipe inwards from a screen edge opens that side.
  useEffect(() => {
    if (!isMobile) return;
    let start: { x: number; y: number; side: Side } | null = null;
    const down = (e: TouchEvent) => {
      const t = e.touches[0];
      start = null;
      if (!t || overlayAbovePanels()) return;
      if (t.clientX < 20) start = { x: t.clientX, y: t.clientY, side: "left" };
      else if (t.clientX > window.innerWidth - 20) start = { x: t.clientX, y: t.clientY, side: "right" };
    };
    const move = (e: TouchEvent) => {
      const t = e.touches[0];
      if (!start || !t) return;
      const dx = t.clientX - start.x;
      if (Math.abs(t.clientY - start.y) > 40) start = null;
      else if ((start.side === "left" && dx > 48) || (start.side === "right" && dx < -48)) {
        openPanel(start.side, "sticky");
        start = null;
      }
    };
    window.addEventListener("touchstart", down, { passive: true });
    window.addEventListener("touchmove", move, { passive: true });
    return () => {
      window.removeEventListener("touchstart", down);
      window.removeEventListener("touchmove", move);
    };
  }, [isMobile, openPanel]);

  const api = useMemo<PanelsApi>(
    () => ({
      isMobile,
      canHover,
      mode,
      pinned,
      docked,
      widths,
      rightIsArea,
      expanded,
      open: openPanel,
      close: closePanel,
      toggle,
      setPinned,
      setWidth,
      resetWidth,
      setExpanded,
      hoverEnter,
      hoverLeave,
      triggerRef,
    }),
    [
      isMobile,
      canHover,
      mode,
      pinned,
      docked,
      widths,
      rightIsArea,
      expanded,
      openPanel,
      closePanel,
      toggle,
      setPinned,
      setWidth,
      resetWidth,
      hoverEnter,
      hoverLeave,
      triggerRef,
    ]
  );

  return <PanelsContext.Provider value={api}>{children}</PanelsContext.Provider>;
}

const MOD = isMacPlatform() ? "⌘" : "Ctrl+";

/** Top-bar trigger: hover intent opens a peek, click or Enter opens it until dismissed. */
export function PanelTrigger({
  side,
  label,
  children,
  className,
}: {
  side: Side;
  label: string;
  children: ReactNode;
  className?: string;
}) {
  const p = usePanels();
  const active = Boolean(p.mode[side]) || p.docked[side];
  return (
    <button
      ref={p.triggerRef(side)}
      type="button"
      aria-label={label}
      aria-expanded={active}
      aria-controls={panelId(side)}
      data-tip={label}
      data-tip-kbd={`${MOD}${side === "left" ? "B" : "I"}`}
      onMouseEnter={() => p.hoverEnter(side)}
      onMouseLeave={() => p.hoverLeave(side)}
      onClick={() => p.toggle(side)}
      className={cn(
        // Above the scrim, so the other panel stays one hover away.
        "hespa-press relative z-[45] grid h-10 w-10 shrink-0 place-items-center rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer md:h-8 md:w-8",
        active && "bg-accent text-foreground",
        className
      )}
    >
      {children}
    </button>
  );
}

const ABOVE_PANELS =
  '[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"], [data-radix-popper-content-wrapper]';

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Keeps Tab inside a floating panel and moves focus in when it opens. */
function useFocusTrap(ref: RefObject<HTMLElement | null>, active: boolean) {
  useEffect(() => {
    const el = ref.current;
    if (!active || !el) return;
    // An explicit target (e.g. a filter field), else the panel itself, so no control shows
    // a focus ring just because the panel opened.
    // Retried for a few frames: the panel only becomes focusable once its visibility flips.
    let frame = 0;
    let tries = 0;
    const moveIn = () => {
      if (el.contains(document.activeElement)) return;
      const target = el.querySelector<HTMLElement>("[data-autofocus]") ?? el;
      target.focus({ preventScroll: true });
      if (!el.contains(document.activeElement) && ++tries < 20) frame = window.requestAnimationFrame(moveIn);
    };
    const t = window.setTimeout(moveIn, 0);
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Tab") return;
      const items = Array.from(el.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
        (n) => n.offsetParent !== null
      );
      const first = items[0];
      const last = items[items.length - 1];
      if (!first || !last) return;
      if (e.shiftKey && (document.activeElement === first || document.activeElement === el)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    };
    // Focus that lands outside (e.g. a closing dialog restoring it) comes back, unless it
    // went to a layer above the panel or to a panel trigger.
    const onFocusIn = (e: FocusEvent) => {
      const target = e.target;
      if (!(target instanceof HTMLElement) || el.contains(target)) return;
      if (target.closest(`${ABOVE_PANELS}, [aria-controls^="edge-panel-"], [data-edge-panel]`)) return;
      el.focus({ preventScroll: true });
    };
    el.addEventListener("keydown", onKey);
    document.addEventListener("focusin", onFocusIn);
    return () => {
      window.clearTimeout(t);
      window.cancelAnimationFrame(frame);
      el.removeEventListener("keydown", onKey);
      document.removeEventListener("focusin", onFocusIn);
    };
  }, [active, ref]);
}

/**
 * The panel. Docked (in the page flow) when pinned on a wide screen, otherwise a floating
 * overlay; a full-height sheet on phones.
 */
export function EdgePanel({
  side,
  label,
  children,
}: {
  side: Side;
  label: string;
  children: ReactNode;
}) {
  const p = usePanels();
  const docked = p.docked[side];
  const m = p.mode[side];
  const visible = docked || m !== null;
  const ref = useRef<HTMLElement | null>(null);
  const area = side === "right" && p.rightIsArea;
  useFocusTrap(ref, !docked && m === "sticky");

  // Closing returns focus to the trigger (it would otherwise fall to the page).
  const wasVisible = useRef(visible);
  const triggerRef = p.triggerRef(side);
  useEffect(() => {
    if (wasVisible.current && !visible && ref.current?.contains(document.activeElement)) {
      triggerRef.current?.focus({ preventScroll: true });
    }
    wasVisible.current = visible;
  }, [visible, triggerRef]);

  const swipe = useSwipeToDismiss(ref, side, p.isMobile && !area && visible, () => p.close(side));

  let width: number | undefined;
  if (!p.isMobile) {
    width = area ? (p.expanded ? expandedPanelWidth(window.innerWidth) : p.widths.area) : p.widths[side];
  }

  return (
    <aside
      ref={ref}
      id={panelId(side)}
      data-edge-panel={side}
      role={docked ? "complementary" : "dialog"}
      aria-modal={!docked && m === "sticky" ? true : undefined}
      aria-label={label}
      inert={!visible}
      tabIndex={-1}
      data-side={side}
      data-state={visible ? "open" : "closed"}
      data-docked={docked || undefined}
      onMouseEnter={() => m === "hover" && p.hoverEnter(side)}
      onMouseLeave={() => m === "hover" && p.hoverLeave(side)}
      {...swipe}
      style={width ? { width } : undefined}
      className={cn(
        "hespa-edge-panel flex flex-col overflow-hidden bg-popover text-popover-foreground outline-none",
        p.isMobile
          ? cn(
              "fixed inset-y-0 z-50 touch-pan-y shadow-xl",
              area
                ? "inset-x-0 w-full"
                : cn(
                    "w-[min(360px,88vw)] border-border",
                    side === "left" ? "left-0 rounded-r-2xl border-r" : "right-0 rounded-l-2xl border-l"
                  )
            )
          : docked
            ? cn("relative z-10 my-2 shrink-0 rounded-2xl border border-border shadow-sm", side === "left" ? "ml-2" : "mr-2")
            : cn(
                "fixed bottom-2 top-2 z-50 max-w-[calc(100vw-1rem)] rounded-2xl border border-border shadow-xl",
                side === "left" ? "left-2" : "right-2"
              )
      )}
    >
      {children}
      {!p.isMobile && <ResizeHandle side={side} widthKey={area ? "area" : side} />}
    </aside>
  );
}

/**
 * Mobile: drag a floating panel back toward its edge to dismiss it. It follows the finger
 * (with resistance the other way); a quick flick or a drag past a third of its width
 * closes it, otherwise it springs back.
 */
function useSwipeToDismiss(
  ref: RefObject<HTMLElement | null>,
  side: Side,
  enabled: boolean,
  onDismiss: () => void
) {
  const drag = useRef<{ id: number; x: number; y: number; t: number; dx: number; active: boolean } | null>(null);
  if (!enabled) return {};
  const sign = side === "left" ? -1 : 1;
  const reset = (el: HTMLElement) => {
    el.style.transition = "";
    el.style.transform = "";
  };
  return {
    onPointerDown: (e: ReactPointerEvent<HTMLElement>) => {
      if (e.pointerType !== "touch" || drag.current) return;
      drag.current = { id: e.pointerId, x: e.clientX, y: e.clientY, t: performance.now(), dx: 0, active: false };
    },
    onPointerMove: (e: ReactPointerEvent<HTMLElement>) => {
      const d = drag.current;
      const el = ref.current;
      if (!d || !el || e.pointerId !== d.id) return;
      const dx = e.clientX - d.x;
      const dy = e.clientY - d.y;
      if (!d.active) {
        if (Math.abs(dx) < 8 || Math.abs(dx) < Math.abs(dy) * 1.2) {
          if (Math.abs(dy) > 12) drag.current = null; // a vertical scroll
          return;
        }
        d.active = true;
        d.t = performance.now();
        d.x = e.clientX;
        el.setPointerCapture(e.pointerId);
        el.style.transition = "none";
        return;
      }
      // Toward the edge: 1:1. Away from it: damped.
      const toward = dx * sign > 0;
      d.dx = toward ? dx : dx * 0.15;
      el.style.transform = `translateX(${d.dx}px)`;
    },
    onPointerUp: (e: ReactPointerEvent<HTMLElement>) => {
      const d = drag.current;
      const el = ref.current;
      drag.current = null;
      if (!d || !el || !d.active || e.pointerId !== d.id) return;
      const distance = d.dx * sign;
      const velocity = distance / Math.max(1, performance.now() - d.t);
      reset(el);
      if (velocity > 0.11 || distance > el.offsetWidth / 3) onDismiss();
    },
    onPointerCancel: () => {
      const el = ref.current;
      drag.current = null;
      if (el) reset(el);
    },
  };
}

function ResizeHandle({ side, widthKey }: { side: Side; widthKey: WidthKey }) {
  const p = usePanels();
  const current = widthKey === "area" && p.expanded ? expandedPanelWidth(window.innerWidth) : p.widths[widthKey];
  const { setWidth, setExpanded, resetWidth } = p;
  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const startX = e.clientX;
    const startW = current;
    const el = e.currentTarget;
    el.setPointerCapture(e.pointerId);
    el.dataset.dragging = "";
    if (widthKey === "area") setExpanded(false);
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
    const move = (ev: PointerEvent) =>
      setWidth(widthKey, startW + (side === "left" ? ev.clientX - startX : startX - ev.clientX));
    const up = () => {
      delete el.dataset.dragging;
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };
  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const step = e.shiftKey ? 48 : 16;
    const grow = side === "left" ? "ArrowRight" : "ArrowLeft";
    const shrink = side === "left" ? "ArrowLeft" : "ArrowRight";
    if (e.key !== grow && e.key !== shrink) return;
    e.preventDefault();
    if (widthKey === "area") setExpanded(false);
    setWidth(widthKey, current + (e.key === grow ? step : -step));
  };
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize panel"
      aria-valuenow={current}
      aria-valuemin={widthKey === "area" ? AREA_MIN_WIDTH : PANEL_MIN_WIDTH}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
      onDoubleClick={() => resetWidth(widthKey)}
      data-tip="Drag to resize, double-click to reset"
      className={cn(
        "group absolute inset-y-4 z-10 w-2.5 cursor-col-resize touch-none focus-visible:outline-none",
        side === "left" ? "right-0" : "left-0"
      )}
    >
      <span className="hespa-resize-grip absolute inset-y-0 left-[calc(50%-1px)] w-0.5 rounded-full bg-signal/70 shadow-[0_0_10px_var(--signal)] group-focus-visible:bg-ring" />
    </div>
  );
}

/** Dims the chat behind a floating panel; a click closes the panel. */
export function PanelScrim() {
  const p = usePanels();
  const side = SIDES.find((s) => p.mode[s] !== null);
  return (
    <div
      aria-hidden
      data-state={side ? "open" : "closed"}
      onClick={() => side && p.close(side)}
      className="hespa-panel-scrim fixed inset-0 z-40 bg-[var(--overlay)]"
    />
  );
}

const HEADER_BTN =
  "hespa-press inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-md text-subtle-foreground hover:bg-accent hover:text-foreground cursor-pointer md:h-7 md:w-7";

/** Pin / expand / close buttons for a panel header. */
export function PanelControls({ side, expandable = false }: { side: Side; expandable?: boolean }) {
  const p = usePanels();
  const docked = p.docked[side];
  return (
    <div className="flex shrink-0 items-center gap-0.5">
      {expandable && !p.isMobile && (
        <button
          type="button"
          onClick={() => p.setExpanded(!p.expanded)}
          aria-label={p.expanded ? "Collapse panel" : "Expand panel"}
          data-tip={p.expanded ? "Collapse panel" : "Expand panel"}
          className={HEADER_BTN}
        >
          {p.expanded ? <Minimize2 className="h-3.5 w-3.5" /> : <Maximize2 className="h-3.5 w-3.5" />}
        </button>
      )}
      {!p.isMobile && (
        <button
          type="button"
          onClick={() => p.setPinned(side, !p.pinned[side])}
          aria-label={docked ? "Unpin panel" : "Pin panel"}
          aria-pressed={docked}
          data-tip={docked ? "Unpin: float over the chat" : "Pin: dock beside the chat"}
          className={cn(HEADER_BTN, docked && "text-foreground")}
        >
          {docked ? <PinOff className="h-3.5 w-3.5" /> : <Pin className="h-3.5 w-3.5" />}
        </button>
      )}
      <button
        type="button"
        onClick={() => (docked ? p.toggle(side) : p.close(side))}
        aria-label="Close panel"
        data-tip="Close"
        data-tip-kbd="Esc"
        className={HEADER_BTN}
      >
        <X className="h-4 w-4" />
      </button>
    </div>
  );
}
