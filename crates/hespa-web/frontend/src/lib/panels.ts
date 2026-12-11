// Floating edge panels: shared types, the context and pure sizing helpers. The components
// live in components/shell/EdgePanels.tsx.
//
// The workspace has two edge panels. The left one holds navigation, the right one the
// session inspector or a workspace area (Memory, Kanban, …). A panel floats over the chat
// (a scrim dims the chat behind it) until it is pinned. A pinned panel docks beside the chat
// and can be resized. Pin state and widths are kept per device in localStorage.

import { createContext, useContext, type RefObject } from "react";

export type Side = "left" | "right";
/** `hover`: a peek opened by hover intent, closes when the pointer leaves. `sticky`: opened
 * by click or shortcut, stays until dismissed (focus is trapped inside). */
export type OpenMode = "hover" | "sticky";
/** Which width a resize changes: the left panel, the inspector, or the area panel. */
export type WidthKey = "left" | "right" | "area";

export const PANELS_STORAGE_KEY = "hespa-panels-v1";
export const HOVER_OPEN_MS = 150;
export const HOVER_CLOSE_MS = 320;
export const PANEL_MIN_WIDTH = 320;
export const AREA_MIN_WIDTH = 480;
/** Below this viewport width panels are full-height sheets without hover or pinning. */
export const PANEL_MOBILE_QUERY = "(max-width: 767px)";
export const PANEL_HOVER_QUERY = "(hover: hover) and (pointer: fine)";

export interface PersistedPanels {
  left: { pinned: boolean; width: number | null };
  right: { pinned: boolean; width: number | null };
  area: number | null;
}

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, Math.round(v)));

/** Default width: a third of the window for the side panels, half for an area. */
export function defaultPanelWidth(key: WidthKey, viewport: number): number {
  if (key === "area") return clamp(viewport * 0.5, 640, 960);
  return clamp(viewport * 0.33, 360, 520);
}

/** Keeps a dragged width within sensible bounds for the viewport. */
export function clampPanelWidth(key: WidthKey, width: number, viewport: number): number {
  if (key === "area") {
    return clamp(width, AREA_MIN_WIDTH, Math.max(AREA_MIN_WIDTH, viewport - 96));
  }
  return clamp(width, PANEL_MIN_WIDTH, Math.max(PANEL_MIN_WIDTH, Math.min(760, viewport * 0.6)));
}

/** Width of an expanded area panel: nearly the whole window. */
export function expandedPanelWidth(viewport: number): number {
  return Math.max(AREA_MIN_WIDTH, Math.min(viewport - 96, 1400));
}

function readWidth(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) && v > 0 ? v : null;
}

/** Parses the stored panel layout, tolerating anything malformed. */
export function parsePersistedPanels(raw: string | null): PersistedPanels {
  const out: PersistedPanels = {
    left: { pinned: false, width: null },
    right: { pinned: false, width: null },
    area: null,
  };
  if (!raw) return out;
  try {
    const v: unknown = JSON.parse(raw);
    if (!v || typeof v !== "object") return out;
    const o = v as Record<string, unknown>;
    for (const side of ["left", "right"] as const) {
      const s = o[side];
      if (s && typeof s === "object") {
        const r = s as Record<string, unknown>;
        out[side] = { pinned: r.pinned === true, width: readWidth(r.width) };
      }
    }
    out.area = readWidth(o.area);
  } catch {
    // Corrupt value: start from the defaults.
  }
  return out;
}

export interface PanelsApi {
  isMobile: boolean;
  canHover: boolean;
  /** Open mode of an overlay panel, `null` when closed or docked. */
  mode: Record<Side, OpenMode | null>;
  pinned: Record<Side, boolean>;
  /** Pinned and on a screen wide enough to dock. */
  docked: Record<Side, boolean>;
  widths: Record<WidthKey, number>;
  /** The right panel shows an area (wider) instead of the inspector. */
  rightIsArea: boolean;
  expanded: boolean;
  open: (side: Side, mode?: OpenMode) => void;
  close: (side: Side) => void;
  toggle: (side: Side) => void;
  setPinned: (side: Side, pinned: boolean) => void;
  setWidth: (key: WidthKey, width: number) => void;
  resetWidth: (key: WidthKey) => void;
  setExpanded: (expanded: boolean) => void;
  hoverEnter: (side: Side) => void;
  hoverLeave: (side: Side) => void;
  triggerRef: (side: Side) => RefObject<HTMLButtonElement | null>;
}

export const PanelsContext = createContext<PanelsApi | null>(null);

export function usePanels(): PanelsApi {
  const v = useContext(PanelsContext);
  if (!v) throw new Error("usePanels must be used inside PanelsProvider");
  return v;
}

export function panelId(side: Side): string {
  return `edge-panel-${side}`;
}

/** True while something layered over the panels (a dialog, menu or listbox) is open. */
export function overlayAbovePanels(): boolean {
  return Boolean(
    document.querySelector(
      '[role="dialog"]:not([data-edge-panel]), [role="alertdialog"], [role="menu"], [role="listbox"]'
    )
  );
}
