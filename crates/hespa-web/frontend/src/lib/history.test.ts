import { describe, expect, it } from "vitest";
import { SID, ev } from "./testFixtures";
import {
  HISTORY_PAGE,
  applyOlderPage,
  jumpNeedsOlderHistory,
  mergeEvents,
  olderPageRequest,
  windowFromReplay,
} from "./history";
import { buildTimelineFromReplay } from "./timeline";
import type { SessionEvent } from "./types";

const user = (seq: number, text: string) =>
  ev(seq, { kind: "user_message", delivery_id: `d${seq}`, text, attachments: [] });
const reply = (seq: number, text: string) => ev(seq, { kind: "assistant_text", text });
const seqs = (events: SessionEvent[]) => events.map((e) => e.seq);

describe("mergeEvents", () => {
  it("merges ascending by seq and keeps the first copy of a seq", () => {
    const loaded = [reply(5, "e"), reply(7, "g")];
    const older = [reply(1, "a"), reply(5, "dup"), reply(6, "f")];
    const merged = mergeEvents(older, loaded);
    expect(seqs(merged)).toEqual([1, 5, 6, 7]);
    expect(merged[1].payload).toEqual({ kind: "assistant_text", text: "dup" });
    expect(mergeEvents([], loaded)).toBe(loaded);
    expect(mergeEvents(older, [])).toBe(older);
  });

  it("never collapses ephemeral events (seq 0)", () => {
    const merged = mergeEvents([ev(0, { kind: "text_delta", text: "a" })], [ev(0, { kind: "text_delta", text: "b" })]);
    expect(merged).toHaveLength(2);
  });
});

describe("history window", () => {
  it("is null for a full replay and follows the window of a tail replay", () => {
    expect(windowFromReplay(SID, [reply(1, "a")], null)).toBeNull();
    const win = windowFromReplay(SID, [user(85, "q"), reply(86, "a")], {
      start_seq: 85,
      has_older: true,
      reset: true,
    });
    expect(win).toEqual({ sessionId: SID, startSeq: 85, hasOlder: true, loading: false });
  });

  it("requests pages back to the start without duplicate requests in flight", () => {
    let win = windowFromReplay(SID, [user(85, "q")], { start_seq: 85, has_older: true, reset: true });
    const req = olderPageRequest(win);
    expect(req).toEqual({ type: "load_older_events", session_id: SID, before_seq: 85, limit: HISTORY_PAGE });
    win = { ...win!, loading: true };
    expect(olderPageRequest(win)).toBeNull();

    win = applyOlderPage(win, 85, [reply(40, "x"), reply(84, "y")], true);
    expect(win).toMatchObject({ startSeq: 40, hasOlder: true, loading: false });
    // A stale page (another request answered first) only clears `loading`.
    win = applyOlderPage({ ...win, loading: true }, 85, [reply(60, "z")], true);
    expect(win).toMatchObject({ startSeq: 40, loading: false });

    win = applyOlderPage(win, 40, [reply(1, "a")], false);
    expect(win).toMatchObject({ startSeq: 1, hasOlder: false });
    expect(olderPageRequest(win)).toBeNull();
    // An empty last page settles `hasOlder` too.
    expect(applyOlderPage({ ...win, startSeq: 3, hasOlder: true }, 3, [], false).hasOlder).toBe(false);
  });

  it("loads down to a search hit outside the window, even while a page is loading", () => {
    const win = { sessionId: SID, startSeq: 500, hasOlder: true, loading: true };
    expect(jumpNeedsOlderHistory(win, SID, 100)).toBe(true);
    expect(jumpNeedsOlderHistory(win, SID, 500)).toBe(false);
    expect(jumpNeedsOlderHistory(win, "other", 100)).toBe(false);
    expect(jumpNeedsOlderHistory(null, SID, 1)).toBe(false);
    expect(olderPageRequest(win, 80)).toEqual({
      type: "load_older_events",
      session_id: SID,
      before_seq: 500,
      limit: HISTORY_PAGE,
      down_to_seq: 80,
    });
    expect(olderPageRequest(win, 600)).toBeNull();
    expect(olderPageRequest(win, -5)?.down_to_seq).toBe(0);
  });

  it("rebuilds the same timeline from prepended pages as from one full replay", () => {
    const history: SessionEvent[] = [
      user(1, "first"),
      ev(2, { kind: "tool_call", tool_use_id: "t1", tool_name: "Read", input: { file_path: "a.rs" } }),
      ev(3, { kind: "tool_result", tool_use_id: "t1", content: "ok", is_error: false }),
      reply(4, "done"),
      user(5, "second"),
      reply(6, "again"),
    ];
    // The tail starts between the tool call and its result: the result is dropped until
    // the older page arrives, then the rebuilt timeline matches the full replay.
    const tail = history.slice(2);
    const older = history.slice(0, 2);
    const partial = buildTimelineFromReplay(tail).items;
    expect(partial.some((it) => it.kind === "tool")).toBe(false);
    const rebuilt = buildTimelineFromReplay(mergeEvents(older, tail)).items;
    expect(rebuilt).toEqual(buildTimelineFromReplay(history).items);
  });
});
