import { describe, expect, it } from "vitest";
import {
  type Route,
  buildPath,
  parseRoute,
  parseSeqHash,
  pickJumpTarget,
  sameTarget,
  timelineItemSeq,
} from "./router";

const SID = "0b7f6c1e-3c47-4d55-9a57-1e8d1d2f5a10";

function roundTrip(route: Route): Route {
  const path = buildPath(route);
  const url = new URL(path, "http://localhost");
  return parseRoute(url.pathname, url.search, url.hash);
}

describe("router", () => {
  it("round-trips every route kind", () => {
    const routes: Route[] = [
      { kind: "home" },
      { kind: "bot", bot: "coder" },
      { kind: "bot", bot: "My Bot / ü" },
      { kind: "session", bot: "coder", session: SID, seq: null },
      { kind: "session", bot: "Ärger bot", session: SID, seq: 42 },
      { kind: "room", room: SID },
      { kind: "view", view: "kanban" },
      { kind: "view", view: "needs_you" },
      { kind: "view", view: "mission_control" },
      { kind: "overlay", overlay: "inbox" },
      { kind: "overlay", overlay: "settings" },
      { kind: "overlay", overlay: "channels" },
    ];
    for (const r of routes) expect(roundTrip(r)).toEqual(r);
  });

  it("uses short view paths", () => {
    expect(buildPath({ kind: "view", view: "needs_you" })).toBe("/needs");
    expect(buildPath({ kind: "view", view: "mission_control" })).toBe("/running");
    expect(buildPath({ kind: "bot", bot: "My Bot" })).toBe("/b/My%20Bot");
    expect(buildPath({ kind: "session", bot: "a", session: SID, seq: 7 })).toBe(
      `/b/a/s/${SID}#seq-7`
    );
  });

  it("understands legacy ?session= links and keeps their anchor", () => {
    expect(parseRoute("/", `?session=${SID}`, "#seq-9")).toEqual({
      kind: "session",
      bot: null,
      session: SID,
      seq: 9,
    });
  });

  it("falls back to home for unknown or malformed paths", () => {
    expect(parseRoute("/nope")).toEqual({ kind: "home" });
    expect(parseRoute("/kanban/extra")).toEqual({ kind: "home" });
    expect(parseRoute("/b/")).toEqual({ kind: "home" });
    expect(parseRoute("/b/%E0%A4%A")).toEqual({ kind: "home" });
    expect(parseRoute("/b/x/s/")).toEqual({ kind: "bot", bot: "x" });
  });

  it("parses only positive seq anchors", () => {
    expect(parseSeqHash("#seq-12")).toBe(12);
    expect(parseSeqHash("seq-3")).toBe(3);
    expect(parseSeqHash("#seq-0")).toBeNull();
    expect(parseSeqHash("#seq-x")).toBeNull();
    expect(parseSeqHash("")).toBeNull();
  });

  it("compares targets ignoring the anchor", () => {
    const a: Route = { kind: "session", bot: "a", session: SID, seq: 1 };
    const b: Route = { kind: "session", bot: "renamed", session: SID, seq: null };
    expect(sameTarget(a, b)).toBe(true);
    expect(sameTarget(a, { kind: "bot", bot: "a" })).toBe(false);
  });

  it("finds the timeline item for a seq, or the next one", () => {
    expect(timelineItemSeq("u-12-abc")).toBe(12);
    expect(timelineItemSeq("a-3")).toBe(3);
    expect(timelineItemSeq("tc-sub-x")).toBeNull();
    const ids = ["u-2-d", "a-4", "tool-x", "a-9"];
    expect(pickJumpTarget(ids, 4)).toEqual({ id: "a-4", exact: true });
    expect(pickJumpTarget(ids, 5)).toEqual({ id: "a-9", exact: false });
    expect(pickJumpTarget(ids, 10)).toBeNull();
  });
});
