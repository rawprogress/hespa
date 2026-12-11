import { describe, expect, it } from "vitest";
import {
  USAGE,
  SID,
  deepFreeze,
  ev,
  type LoosePayload,
  permission,
  stream,
} from "./testFixtures";
import {
  addPendingPermission,
  appendEventToTimeline,
  buildTimelineFromReplay,
  inspectEventEffects,
  nextIsStreaming,
  nextLiveBuffer,
  removePermission,
  withdrawPermission,
} from "./timeline";
import type {
  EventPayload,
  PendingPermission,
  SessionEvent,
  TimelineItem,
  ToolTimelineItem,
  WithdrawnPermission,
} from "./types";

/** Client state touched by live session events (mirrors `applyLiveEvent` in the store). */
interface LiveState {
  items: TimelineItem[];
  liveText: string;
  liveThinking: string;
  isStreaming: boolean;
  pending: PendingPermission[];
  withdrawn: WithdrawnPermission[];
}

const EMPTY_LIVE: LiveState = {
  items: [],
  liveText: "",
  liveThinking: "",
  isStreaming: false,
  pending: [],
  withdrawn: [],
};

function applyLive(state: LiveState, e: SessionEvent): LiveState {
  const fx = inspectEventEffects(e);
  let { pending, withdrawn } = state;
  if (fx.permReq) pending = addPendingPermission(pending, fx.permReq);
  if (fx.permResolvedId) pending = removePermission(pending, fx.permResolvedId);
  if (fx.permCancelled) {
    const { requestId, reason } = fx.permCancelled;
    const shown = pending.find((p) => p.request_id === requestId);
    pending = removePermission(pending, requestId);
    withdrawn = withdrawPermission(withdrawn, shown, reason);
  }
  return {
    items: fx.mutatesTimeline ? appendEventToTimeline(state.items, e) : state.items,
    liveText: nextLiveBuffer(state.liveText, fx.liveDeltaText, fx.clearLiveText),
    liveThinking: nextLiveBuffer(state.liveThinking, fx.liveDeltaThinking, fx.clearLiveThinking),
    isStreaming: nextIsStreaming(state.isStreaming, fx),
    pending,
    withdrawn,
  };
}

function foldLive(events: SessionEvent[], init: LiveState = EMPTY_LIVE): LiveState {
  return events.reduce(applyLive, init);
}

function append(items: TimelineItem[], ...events: SessionEvent[]): TimelineItem[] {
  return events.reduce(appendEventToTimeline, items);
}

function toolItems(items: TimelineItem[]): ToolTimelineItem[] {
  return items.filter((i): i is ToolTimelineItem => i.kind === "tool");
}

describe("inspectEventEffects", () => {
  it("routes deltas to the live buffers without touching the timeline", () => {
    expect(inspectEventEffects(ev(1, { kind: "text_delta", text: "Hi" }))).toEqual({
      mutatesTimeline: false,
      liveDeltaText: "Hi",
    });
    expect(inspectEventEffects(ev(2, { kind: "thinking_delta", text: "hmm" }))).toEqual({
      mutatesTimeline: false,
      liveDeltaThinking: "hmm",
    });
  });

  it("final assistant text / thinking clear their live buffer, and only non-empty text mutates", () => {
    expect(inspectEventEffects(ev(1, { kind: "assistant_text", text: "Done" }))).toEqual({
      mutatesTimeline: true,
      clearLiveText: true,
    });
    expect(inspectEventEffects(ev(2, { kind: "assistant_text", text: "" }))).toEqual({
      mutatesTimeline: false,
      clearLiveText: true,
    });
    expect(inspectEventEffects(ev(3, { kind: "assistant_thinking", text: "plan" }))).toEqual({
      mutatesTimeline: true,
      clearLiveThinking: true,
    });
  });

  it("builds a pending permission from a request, stamped with session and time", () => {
    const e = ev(7, {
      kind: "permission_request",
      request_id: "r1",
      tool_name: "Edit",
      input: { path: "a.rs" },
    });
    const fx = inspectEventEffects(e);
    expect(fx.mutatesTimeline).toBe(false);
    expect(fx.permReq).toEqual({
      request_id: "r1",
      session_id: SID,
      tool_use_id: null,
      tool_name: "Edit",
      description: null,
      input: { path: "a.rs" },
      created_at: e.ts,
    });
    expect(fx.permReq).not.toHaveProperty("suggestions");
  });

  it("keeps permission suggestions only when there are some", () => {
    const base = { kind: "permission_request", request_id: "r", tool_name: "Bash", input: {} } as const;
    expect(inspectEventEffects(ev(1, { ...base, suggestions: [] })).permReq).not.toHaveProperty(
      "suggestions"
    );
    expect(
      inspectEventEffects(ev(1, { ...base, suggestions: [{ rule: "x" }] })).permReq?.suggestions
    ).toEqual([{ rule: "x" }]);
  });

  it("maps permission decisions and cancellations to the request id", () => {
    expect(
      inspectEventEffects(
        ev(1, { kind: "permission_decision", request_id: "r1", behavior: { kind: "allow_once" } })
      ).permResolvedId
    ).toBe("r1");
    expect(
      inspectEventEffects(ev(2, { kind: "permission_cancelled", request_id: "r2" })).permCancelled
    ).toEqual({ requestId: "r2", reason: "" });
    expect(
      inspectEventEffects(
        ev(3, { kind: "permission_cancelled", request_id: "r3", reason: "timeout" })
      ).permCancelled
    ).toEqual({ requestId: "r3", reason: "timeout" });
  });

  it("ends the stream on turn_complete and error", () => {
    const done = inspectEventEffects(
      ev(1, { kind: "turn_complete", usage: USAGE, is_error: false })
    );
    expect(done).toEqual({
      mutatesTimeline: true,
      clearLiveText: true,
      clearLiveThinking: true,
      endStream: true,
    });
    const noUsage = inspectEventEffects(
      ev(2, { kind: "turn_complete", usage: null, is_error: false } as unknown as EventPayload)
    );
    expect(noUsage.mutatesTimeline).toBe(false);
    expect(noUsage.endStream).toBe(true);
    expect(inspectEventEffects(ev(3, { kind: "error", message: "boom" }))).toMatchObject({
      mutatesTimeline: true,
      endStream: true,
    });
  });

  it("surfaces session_init and rate_limit side data", () => {
    const init: LoosePayload = {
      kind: "session_init",
      model: "m-1",
      claude_code_version: "",
      permission_mode: "default",
      api_key_source: "",
      tools: [],
      mcp_servers: [],
    };
    expect(inspectEventEffects(ev(1, init)).sessionInit).toEqual(init);
    const info = { status: "allowed", rate_limit_type: null, utilization: 0.5, resets_at: null };
    expect(inspectEventEffects(ev(2, { kind: "rate_limit", info })).rateLimit).toEqual(info);
  });

  it("ignores state-only kinds and empty payloads", () => {
    const silent: LoosePayload[] = [
      { kind: "context_usage", usage: { used_tokens: 1, window_tokens: 2 } } as unknown as EventPayload,
      { kind: "background_tasks_changed", active_count: 0 },
      { kind: "deliverables", files: [] },
      { kind: "tool_image", tool_use_id: "t", media_type: "image/png", file: null },
      { kind: "not_a_real_kind" } as unknown as EventPayload,
    ];
    for (const p of silent) {
      expect(inspectEventEffects(ev(1, p))).toEqual({ mutatesTimeline: false });
    }
  });
});

describe("appendEventToTimeline", () => {
  it("appends items in event order with seq-derived ids", () => {
    const items = append(
      [],
      ev(1, { kind: "user_message", delivery_id: "d1", text: "hi" }),
      ev(2, { kind: "assistant_thinking", text: "thinking", duration_ms: 50 }),
      ev(3, { kind: "assistant_text", text: "hello" }),
      ev(4, { kind: "turn_complete", usage: USAGE, is_error: false })
    );
    expect(items.map((i) => i.id)).toEqual(["u-1-d1", "th-2", "a-3", "tm-4"]);
    expect(items[0]).toEqual({
      id: "u-1-d1",
      kind: "user",
      seq: 1,
      text: "hi",
      attachments: [],
      ts: ev(1, { kind: "text_delta", text: "" }).ts,
    });
    expect(items[1]).toMatchObject({ kind: "thinking", text: "thinking", duration_ms: 50 });
    expect(items[3]).toEqual({ id: "tm-4", kind: "turn_meta", usage: USAGE });
  });

  it("is idempotent for duplicate events and returns the same array", () => {
    const events = [
      ev(1, { kind: "user_message", delivery_id: "d1", text: "hi" }),
      ev(2, { kind: "assistant_text", text: "hello" }),
      ev(3, { kind: "system_notice", message: "note" }),
      ev(4, { kind: "error", message: "bad" }),
      ev(5, { kind: "loop_tick", tick: 1, max_ticks: 3 }),
      ev(6, { kind: "context_compacted", trigger: "manual" }),
    ];
    const once = append([], ...events);
    for (const e of events) {
      expect(appendEventToTimeline(once, e)).toBe(once);
    }
  });

  it("returns prev for empty text, missing usage, empty deliverables and unknown kinds", () => {
    const prev = deepFreeze(append([], ev(1, { kind: "assistant_text", text: "x" })));
    const noops: LoosePayload[] = [
      { kind: "assistant_text", text: "" },
      { kind: "assistant_thinking", text: "" },
      { kind: "turn_complete", usage: null, is_error: false } as unknown as EventPayload,
      { kind: "deliverables", files: [] },
      { kind: "text_delta", text: "ignored" },
      { kind: "permission_request", request_id: "r", tool_name: "Bash", input: {} },
    ];
    for (const p of noops) {
      expect(appendEventToTimeline(prev, ev(9, p))).toBe(prev);
    }
  });

  it("pairs tool_result with its tool_call", () => {
    const items = append(
      [],
      ev(1, { kind: "tool_call", tool_use_id: "t1", tool_name: "Bash", input: { command: "ls" } }),
      ev(2, { kind: "tool_call", tool_use_id: "t2", tool_name: "Read", input: { path: "x" } }),
      ev(3, { kind: "tool_result", tool_use_id: "t2", content: "file body", is_error: false }),
      ev(4, { kind: "tool_result", tool_use_id: "t1", content: "denied", is_error: true })
    );
    expect(items).toEqual([
      {
        id: "tc-1-t1",
        kind: "tool",
        tool_use_id: "t1",
        tool_name: "Bash",
        input: { command: "ls" },
        result: "denied",
        is_error: true,
      },
      {
        id: "tc-2-t2",
        kind: "tool",
        tool_use_id: "t2",
        tool_name: "Read",
        input: { path: "x" },
        result: "file body",
        is_error: false,
      },
    ]);
  });

  it("drops a tool_result without a matching tool_call", () => {
    const prev = deepFreeze(
      append([], ev(1, { kind: "tool_call", tool_use_id: "t1", tool_name: "Bash", input: {} }))
    );
    const next = appendEventToTimeline(
      prev,
      ev(2, { kind: "tool_result", tool_use_id: "nope", content: "x", is_error: false })
    );
    expect(next).toBe(prev);
  });

  it("does not duplicate a re-delivered tool_call and keeps a later result stable", () => {
    const call = ev(1, { kind: "tool_call", tool_use_id: "t1", tool_name: "Bash", input: {} });
    const result = ev(2, { kind: "tool_result", tool_use_id: "t1", content: "ok", is_error: false });
    const once = append([], call, result);
    const twice = append(once, call, result);
    expect(twice).toHaveLength(1);
    expect(twice).toEqual(once);
  });

  it("coerces a missing tool_result content / error flag", () => {
    const items = append(
      [],
      ev(1, { kind: "tool_call", tool_use_id: "t1", tool_name: "Bash", input: {} }),
      ev(2, { kind: "tool_result", tool_use_id: "t1" } as unknown as EventPayload)
    );
    expect(toolItems(items)[0]).toMatchObject({ result: "", is_error: false });
  });

  it("nests subagent activity under its Agent tool card", () => {
    const items = append(
      [],
      ev(1, { kind: "tool_call", tool_use_id: "agent-1", tool_name: "Agent", input: { prompt: "go" } }),
      ev(2, {
        kind: "subagent_activity",
        parent_tool_use_id: "agent-1",
        event: { kind: "assistant_text", text: "on it" },
      }),
      ev(3, {
        kind: "subagent_activity",
        parent_tool_use_id: "agent-1",
        event: { kind: "tool_call", tool_use_id: "inner-1", tool_name: "Grep", input: {} },
      }),
      ev(4, {
        kind: "subagent_activity",
        parent_tool_use_id: "agent-1",
        event: { kind: "tool_result", tool_use_id: "inner-1", content: "3 hits", is_error: false },
      })
    );
    expect(items).toHaveLength(1);
    const card = toolItems(items)[0];
    expect(card.steps).toEqual([
      { id: "sa-2", kind: "assistant", text: "on it" },
      {
        id: "sa-3",
        kind: "tool",
        tool_use_id: "inner-1",
        tool_name: "Grep",
        input: {},
        result: "3 hits",
        is_error: false,
      },
    ]);
  });

  it("keeps early subagent steps under a placeholder that the parent call fills in", () => {
    const sub = ev(1, {
      kind: "subagent_activity",
      parent_tool_use_id: "agent-1",
      event: { kind: "assistant_text", text: "early" },
    });
    const placeholder = append([], sub);
    expect(toolItems(placeholder)[0]).toMatchObject({
      id: "tc-sub-agent-1",
      tool_name: "Agent",
      input: null,
    });
    const filled = append(
      placeholder,
      ev(2, { kind: "tool_call", tool_use_id: "agent-1", tool_name: "Task", input: { prompt: "p" } })
    );
    expect(filled).toHaveLength(1);
    expect(toolItems(filled)[0]).toMatchObject({
      id: "tc-sub-agent-1",
      tool_name: "Task",
      input: { prompt: "p" },
      steps: [{ id: "sa-1", kind: "assistant", text: "early" }],
    });
    // Re-delivered subagent step is not duplicated.
    expect(toolItems(append(filled, sub))[0].steps).toHaveLength(1);
  });

  it("fills notice and divider defaults", () => {
    const items = append(
      [],
      ev(1, { kind: "error", message: "" }),
      ev(2, { kind: "system_notice", message: "" }),
      ev(3, { kind: "goal_status_changed", status: "paused", turns_used: 2, max_turns: 5 }),
      ev(4, { kind: "loop_tick", tick: 1, max_ticks: 3 }),
      ev(5, { kind: "context_compacted", trigger: "" })
    );
    expect(items).toEqual([
      { id: "err-1", kind: "notice", text: "Session error", err: true },
      { id: "sys-2", kind: "notice", text: "", err: false },
      { id: "gd-3", kind: "goal_divider", status: "paused", turns_used: 2, max_turns: 5, detail: "" },
      { id: "ld-4", kind: "loop_divider", tick: 1, max_ticks: 3, detail: "" },
      { id: "cc-5", kind: "compact_divider", trigger: "auto", pre_tokens: null, post_tokens: null },
    ]);
  });

  it("never mutates the previous items or the event", () => {
    const prev = deepFreeze(
      append(
        [],
        ev(1, { kind: "tool_call", tool_use_id: "t1", tool_name: "Agent", input: {} }),
        ev(2, { kind: "assistant_text", text: "a" })
      )
    );
    const snapshot = structuredClone(prev);
    const events = deepFreeze([
      ev(3, { kind: "tool_result", tool_use_id: "t1", content: "r", is_error: false }),
      ev(4, {
        kind: "subagent_activity",
        parent_tool_use_id: "t1",
        event: { kind: "assistant_text", text: "inner" },
      }),
      ev(5, { kind: "user_message", delivery_id: "d", text: "next" }),
    ]);
    const next = append(prev, ...events);
    expect(prev).toEqual(snapshot);
    expect(next).not.toBe(prev);
    expect(next).toHaveLength(3);
  });
});

describe("buildTimelineFromReplay", () => {
  it("returns empty state for an empty replay", () => {
    const initial: TimelineItem[] = [];
    const built = buildTimelineFromReplay([], initial);
    expect(built).toEqual({
      items: [],
      maxSeq: 0,
      sessionModel: null,
      slashCommands: [],
      rateLimit: null,
    });
    expect(built.items).toBe(initial);
  });

  it("tracks the highest seq, including non-timeline and out-of-order events", () => {
    const built = buildTimelineFromReplay([
      ev(5, { kind: "text_delta", text: "x" }),
      ev(9, { kind: "rate_limit", info: { status: "ok", rate_limit_type: null, utilization: null, resets_at: null } }),
      ev(3, { kind: "assistant_text", text: "hi" }),
    ]);
    expect(built.maxSeq).toBe(9);
    expect(built.items.map((i) => i.id)).toEqual(["a-3"]);
  });

  it("keeps the latest model, the last non-empty slash command list and the last rate limit", () => {
    const init = (model: string, slash: { name: string }[] | undefined): LoosePayload =>
      ({
        kind: "session_init",
        model,
        claude_code_version: "",
        permission_mode: "",
        api_key_source: "",
        tools: [],
        mcp_servers: [],
        slash_commands: slash?.map((s) => ({ ...s, description: "", argument_hint: "" })),
      }) as LoosePayload;
    const rl = (u: number): LoosePayload => ({
      kind: "rate_limit",
      info: { status: "ok", rate_limit_type: null, utilization: u, resets_at: null },
    });
    const built = buildTimelineFromReplay(
      stream(init("m-1", [{ name: "/a" }]), rl(0.1), init("m-2", []), init("", undefined), rl(0.7))
    );
    expect(built.sessionModel).toBe("m-2");
    expect(built.slashCommands.map((s) => s.name)).toEqual(["/a"]);
    expect(built.rateLimit?.utilization).toBe(0.7);
  });

  it("excludes streaming deltas: the final assistant_text replaces them", () => {
    const built = buildTimelineFromReplay(
      stream(
        { kind: "text_delta", text: "Hel" },
        { kind: "text_delta", text: "lo" },
        { kind: "assistant_text", text: "Hello" },
        { kind: "turn_complete", usage: USAGE, is_error: false }
      )
    );
    expect(built.items).toEqual([
      { id: "a-3", kind: "assistant", seq: 3, text: "Hello" },
      { id: "tm-4", kind: "turn_meta", usage: USAGE },
    ]);
  });

  it("incremental replays onto existing items dedupe overlapping events", () => {
    const events = stream(
      { kind: "user_message", delivery_id: "d1", text: "hi" },
      { kind: "tool_call", tool_use_id: "t1", tool_name: "Bash", input: {} },
      { kind: "tool_result", tool_use_id: "t1", content: "ok", is_error: false },
      { kind: "assistant_text", text: "done" }
    );
    const full = buildTimelineFromReplay(events).items;
    const partial = buildTimelineFromReplay(events.slice(0, 2)).items;
    const resumed = buildTimelineFromReplay(events.slice(1), partial).items;
    expect(resumed).toEqual(full);
    expect(buildTimelineFromReplay(events, full).items).toEqual(full);
  });

  it("does not mutate the initial items", () => {
    const initial = deepFreeze(buildTimelineFromReplay(stream({ kind: "assistant_text", text: "a" })).items);
    const built = buildTimelineFromReplay([ev(2, { kind: "assistant_text", text: "b" })], initial);
    expect(initial).toHaveLength(1);
    expect(built.items).toHaveLength(2);
  });
});

describe("live streaming buffers", () => {
  it("nextLiveBuffer accumulates deltas and a clear wins", () => {
    expect(nextLiveBuffer("", "a", undefined)).toBe("a");
    expect(nextLiveBuffer("a", "b", false)).toBe("ab");
    expect(nextLiveBuffer("ab", undefined, undefined)).toBe("ab");
    expect(nextLiveBuffer("ab", "", undefined)).toBe("ab");
    expect(nextLiveBuffer("ab", "c", true)).toBe("");
    expect(nextLiveBuffer("ab", undefined, true)).toBe("");
  });

  it("nextIsStreaming starts on any delta and stops on endStream", () => {
    expect(nextIsStreaming(false, { mutatesTimeline: false, liveDeltaText: "x" })).toBe(true);
    expect(nextIsStreaming(false, { mutatesTimeline: false, liveDeltaThinking: "x" })).toBe(true);
    expect(nextIsStreaming(true, { mutatesTimeline: false, liveDeltaText: "" })).toBe(true);
    expect(nextIsStreaming(false, { mutatesTimeline: false, liveDeltaText: "" })).toBe(false);
    expect(nextIsStreaming(true, { mutatesTimeline: true, endStream: true })).toBe(false);
    expect(nextIsStreaming(true, { mutatesTimeline: true })).toBe(true);
  });

  it("text deltas accumulate, then assistant_text replaces them with a timeline item", () => {
    const mid = foldLive(
      stream({ kind: "text_delta", text: "Hel" }, { kind: "text_delta", text: "lo" })
    );
    expect(mid).toMatchObject({ liveText: "Hello", isStreaming: true, items: [] });

    const after = applyLive(mid, ev(3, { kind: "assistant_text", text: "Hello" }));
    expect(after.liveText).toBe("");
    expect(after.items).toEqual([{ id: "a-3", kind: "assistant", seq: 3, text: "Hello" }]);
    // Still streaming until the turn ends.
    expect(after.isStreaming).toBe(true);
  });

  it("thinking deltas accumulate independently of text deltas", () => {
    const s = foldLive(
      stream(
        { kind: "thinking_delta", text: "let me " },
        { kind: "text_delta", text: "A" },
        { kind: "thinking_delta", text: "think" },
        { kind: "assistant_thinking", text: "let me think" }
      )
    );
    expect(s.liveThinking).toBe("");
    expect(s.liveText).toBe("A");
    expect(s.items).toEqual([{ id: "th-4", kind: "thinking", text: "let me think", duration_ms: undefined }]);
  });

  it("turn_complete clears both buffers and stops streaming", () => {
    const s = foldLive(
      stream(
        { kind: "thinking_delta", text: "t" },
        { kind: "text_delta", text: "partial" },
        { kind: "turn_complete", usage: USAGE, is_error: false }
      )
    );
    expect(s).toMatchObject({ liveText: "", liveThinking: "", isStreaming: false });
    expect(s.items).toEqual([{ id: "tm-3", kind: "turn_meta", usage: USAGE }]);
  });

  it("an error ends the stream and leaves an error notice", () => {
    const s = foldLive(
      stream({ kind: "text_delta", text: "partial" }, { kind: "error", message: "engine crashed" })
    );
    expect(s).toMatchObject({ liveText: "", isStreaming: false });
    expect(s.items).toEqual([{ id: "err-2", kind: "notice", text: "engine crashed", err: true }]);
  });
});

describe("permission queues", () => {
  it("addPendingPermission dedupes by request id without mutating", () => {
    const prev = deepFreeze([permission("r1")]);
    const next = addPendingPermission(prev, permission("r2"));
    expect(next.map((p) => p.request_id)).toEqual(["r1", "r2"]);
    expect(prev).toHaveLength(1);
    expect(addPendingPermission(next, permission("r2", { tool_name: "Other" }))).toBe(next);
  });

  it("removePermission removes by id and returns prev for unknown ids", () => {
    const prev = deepFreeze([permission("r1"), permission("r2")]);
    expect(removePermission(prev, "r1").map((p) => p.request_id)).toEqual(["r2"]);
    expect(removePermission(prev, "missing")).toBe(prev);
    expect(removePermission([], "x")).toEqual([]);
  });

  it("withdrawPermission records the shown prompt with its reason once", () => {
    const shown = deepFreeze(permission("r1"));
    const prev: WithdrawnPermission[] = deepFreeze([]);
    const next = withdrawPermission(prev, shown, "turn interrupted");
    expect(next).toEqual([{ ...shown, reason: "turn interrupted" }]);
    expect(withdrawPermission(next, shown, "again")).toBe(next);
    expect(withdrawPermission(prev, undefined, "never shown")).toBe(prev);
  });

  it("request -> decision removes the prompt; duplicates are ignored", () => {
    const req: LoosePayload = { kind: "permission_request", request_id: "r1", tool_name: "Bash", input: {} };
    const shown = foldLive(stream(req, req));
    expect(shown.pending.map((p) => p.request_id)).toEqual(["r1"]);
    const decided = applyLive(
      shown,
      ev(3, { kind: "permission_decision", request_id: "r1", behavior: { kind: "allow_once" } })
    );
    expect(decided.pending).toEqual([]);
    expect(decided.withdrawn).toEqual([]);
  });

  it("cancelling a shown prompt moves it to the withdrawn list", () => {
    const s = foldLive(
      stream(
        { kind: "permission_request", request_id: "r1", tool_name: "Bash", input: {} },
        { kind: "permission_request", request_id: "r2", tool_name: "Edit", input: {} },
        { kind: "permission_cancelled", request_id: "r1", reason: "timeout" }
      )
    );
    expect(s.pending.map((p) => p.request_id)).toEqual(["r2"]);
    expect(s.withdrawn).toHaveLength(1);
    expect(s.withdrawn[0]).toMatchObject({ request_id: "r1", tool_name: "Bash", reason: "timeout" });
  });

  it("cancelling an unknown or already-answered prompt is a no-op", () => {
    const s = foldLive(
      stream(
        { kind: "permission_request", request_id: "r1", tool_name: "Bash", input: {} },
        { kind: "permission_decision", request_id: "r1", behavior: { kind: "reject", reason: null } },
        { kind: "permission_cancelled", request_id: "r1" },
        { kind: "permission_cancelled", request_id: "ghost" }
      )
    );
    expect(s.pending).toEqual([]);
    expect(s.withdrawn).toEqual([]);
  });
});
