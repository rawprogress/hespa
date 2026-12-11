import { describe, expect, it } from "vitest";
import {
  AREA_MIN_WIDTH,
  PANEL_MIN_WIDTH,
  clampPanelWidth,
  defaultPanelWidth,
  expandedPanelWidth,
  parsePersistedPanels,
} from "./panels";

describe("edge panel sizing", () => {
  it("defaults to a third of the window for side panels, within 360–520", () => {
    expect(defaultPanelWidth("left", 1440)).toBe(475);
    expect(defaultPanelWidth("right", 900)).toBe(360);
    expect(defaultPanelWidth("left", 2560)).toBe(520);
  });

  it("gives areas half the window, within 640–960", () => {
    expect(defaultPanelWidth("area", 1440)).toBe(720);
    expect(defaultPanelWidth("area", 1000)).toBe(640);
    expect(defaultPanelWidth("area", 2560)).toBe(960);
  });

  it("clamps dragged widths", () => {
    expect(clampPanelWidth("left", 100, 1440)).toBe(PANEL_MIN_WIDTH);
    expect(clampPanelWidth("right", 2000, 1440)).toBe(760);
    expect(clampPanelWidth("right", 2000, 1000)).toBe(600);
    expect(clampPanelWidth("area", 100, 1440)).toBe(AREA_MIN_WIDTH);
    expect(clampPanelWidth("area", 5000, 1440)).toBe(1344);
  });

  it("expands areas to nearly the whole window", () => {
    expect(expandedPanelWidth(1440)).toBe(1344);
    expect(expandedPanelWidth(3000)).toBe(1400);
    expect(expandedPanelWidth(400)).toBe(AREA_MIN_WIDTH);
  });
});

describe("persisted panel layout", () => {
  it("reads pin state and widths", () => {
    const raw = JSON.stringify({
      left: { pinned: true, width: 400 },
      right: { pinned: false, width: 480 },
      area: 800,
    });
    expect(parsePersistedPanels(raw)).toEqual({
      left: { pinned: true, width: 400 },
      right: { pinned: false, width: 480 },
      area: 800,
    });
  });

  it("falls back to defaults on missing or malformed values", () => {
    const empty = { left: { pinned: false, width: null }, right: { pinned: false, width: null }, area: null };
    expect(parsePersistedPanels(null)).toEqual(empty);
    expect(parsePersistedPanels("not json")).toEqual(empty);
    expect(parsePersistedPanels("[1,2]")).toEqual(empty);
    expect(
      parsePersistedPanels(JSON.stringify({ left: { pinned: "yes", width: -5 }, area: "wide" }))
    ).toEqual(empty);
  });
});
