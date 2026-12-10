import { describe, expect, it } from "vitest";
import {
  type SessionsByBot,
  addSessionIfAbsent,
  applyBotMainSession,
  applySessionDeleted,
  applySessionUpdated,
  mainSessionOf,
  sortSessions,
} from "./sessionState";
import { deepFreeze, session } from "./testFixtures";
import type { Session } from "./types";

const ids = (list: Session[] | undefined) => (list ?? []).map((s) => s.id);

describe("sortSessions", () => {
  it("orders main, pinned, active, unread, then newest update / creation", () => {
    const list = deepFreeze([
      session("old", { updated_at: "2026-01-01T00:00:00Z" }),
      session("new", { updated_at: "2026-01-03T00:00:00Z" }),
      session("unread", { unread_count: 2 }),
      session("waiting", { status: "waiting_permission" }),
      session("running", { status: "running", updated_at: "2026-01-02T00:00:00Z" }),
      session("pinned", { pinned: true }),
      session("main", { kind: "main", updated_at: "2020-01-01T00:00:00Z" }),
    ]);
    expect(ids(sortSessions(list))).toEqual([
      "main",
      "pinned",
      "running",
      "waiting",
      "unread",
      "new",
      "old",
    ]);
  });

  it("breaks update ties by creation time and does not mutate the input", () => {
    const list = deepFreeze([
      session("a", { created_at: "2026-01-01T00:00:00Z" }),
      session("b", { created_at: "2026-01-02T00:00:00Z" }),
    ]);
    const sorted = sortSessions(list);
    expect(ids(sorted)).toEqual(["b", "a"]);
    expect(sorted).not.toBe(list);
    expect(ids(list)).toEqual(["a", "b"]);
  });
});

describe("mainSessionOf", () => {
  it("prefers main, then the first unarchived, then the first", () => {
    expect(mainSessionOf([session("t"), session("m", { kind: "main" })])?.id).toBe("m");
    expect(mainSessionOf([session("x", { archived: true }), session("y")])?.id).toBe("y");
    expect(mainSessionOf([session("x", { archived: true })])?.id).toBe("x");
    expect(mainSessionOf([])).toBeNull();
  });
});

describe("applyBotMainSession", () => {
  it("puts the main session first and replaces an older copy", () => {
    const prev: SessionsByBot = deepFreeze({
      "bot-1": [session("t1"), session("m", { title: "stale" })],
      other: [session("o")],
    });
    const next = applyBotMainSession(prev, "bot-1", session("m", { kind: "main", title: "Main" }));
    expect(ids(next["bot-1"])).toEqual(["m", "t1"]);
    expect(next["bot-1"][0].title).toBe("Main");
    expect(next.other).toBe(prev.other);
  });

  it("creates the list for a new bot and is idempotent", () => {
    const main = session("m", { kind: "main", bot_id: "new-bot" });
    const once = applyBotMainSession({}, "new-bot", main);
    expect(ids(once["new-bot"])).toEqual(["m"]);
    expect(applyBotMainSession(once, "new-bot", main)).toEqual(once);
  });
});

describe("applySessionUpdated", () => {
  const base = (): SessionsByBot =>
    deepFreeze({
      "bot-1": sortSessions([
        session("main", { kind: "main" }),
        session("t1", { updated_at: "2026-01-02T00:00:00Z" }),
        session("t2", { updated_at: "2026-01-01T00:00:00Z" }),
      ]),
    });

  it("replaces a known session and re-sorts the list", () => {
    const prev = base();
    const { sessionsByBot, fallbackMainId } = applySessionUpdated(
      prev,
      session("t2", { updated_at: "2026-01-05T00:00:00Z", title: "renamed" }),
      null
    );
    expect(ids(sessionsByBot["bot-1"])).toEqual(["main", "t2", "t1"]);
    expect(sessionsByBot["bot-1"][1].title).toBe("renamed");
    expect(fallbackMainId).toBeNull();
    expect(ids(prev["bot-1"])).toEqual(["main", "t1", "t2"]);
  });

  it("inserts unknown sessions, also for bots without a list yet", () => {
    const added = applySessionUpdated(base(), session("t3", { pinned: true }), null);
    expect(ids(added.sessionsByBot["bot-1"])).toEqual(["main", "t3", "t1", "t2"]);
    const fresh = applySessionUpdated({}, session("x", { bot_id: "bot-9" }), null);
    expect(ids(fresh.sessionsByBot["bot-9"])).toEqual(["x"]);
  });

  it("is idempotent for a duplicate frame", () => {
    const s = session("t1", { updated_at: "2026-01-09T00:00:00Z" });
    const once = applySessionUpdated(base(), s, null).sessionsByBot;
    expect(applySessionUpdated(once, s, null).sessionsByBot).toEqual(once);
  });

  it("names the main thread when the active session gets archived", () => {
    const r = applySessionUpdated(base(), session("t1", { archived: true }), "t1");
    expect(r.fallbackMainId).toBe("main");
  });

  it("falls back to the first unarchived thread when there is no main", () => {
    const prev: SessionsByBot = { "bot-1": [session("a"), session("b")] };
    expect(applySessionUpdated(prev, session("a", { archived: true }), "a").fallbackMainId).toBe(
      "b"
    );
  });

  it("does not fall back for inactive, already-archived or unarchived sessions", () => {
    expect(applySessionUpdated(base(), session("t1", { archived: true }), "t2").fallbackMainId).toBeNull();
    const archived: SessionsByBot = {
      "bot-1": [session("main", { kind: "main" }), session("t1", { archived: true })],
    };
    expect(
      applySessionUpdated(archived, session("t1", { archived: true, title: "x" }), "t1").fallbackMainId
    ).toBeNull();
    expect(applySessionUpdated(base(), session("t1"), "t1").fallbackMainId).toBeNull();
  });
});

describe("applySessionDeleted", () => {
  const prev = (): SessionsByBot =>
    deepFreeze({
      "bot-1": [session("main", { kind: "main" }), session("t1"), session("t2")],
      "bot-2": [session("x", { bot_id: "bot-2" })],
    });

  it("removes the session from its bot only", () => {
    const p = prev();
    const { sessionsByBot, fallbackMainId } = applySessionDeleted(p, "bot-1", "t1", null);
    expect(ids(sessionsByBot["bot-1"])).toEqual(["main", "t2"]);
    expect(sessionsByBot["bot-2"]).toBe(p["bot-2"]);
    expect(fallbackMainId).toBeNull();
    expect(ids(p["bot-1"])).toEqual(["main", "t1", "t2"]);
  });

  it("picks the main thread when the active session is deleted", () => {
    expect(applySessionDeleted(prev(), "bot-1", "t1", "t1").fallbackMainId).toBe("main");
  });

  it("falls back to an archived thread when nothing else is left, else null", () => {
    const onlyArchived: SessionsByBot = {
      "bot-1": [session("t1"), session("arch", { archived: true })],
    };
    expect(applySessionDeleted(onlyArchived, "bot-1", "t1", "t1").fallbackMainId).toBe("arch");
    const last: SessionsByBot = { "bot-1": [session("t1")] };
    const r = applySessionDeleted(last, "bot-1", "t1", "t1");
    expect(r.fallbackMainId).toBeNull();
    expect(r.sessionsByBot["bot-1"]).toEqual([]);
  });

  it("tolerates unknown bots and sessions", () => {
    const r = applySessionDeleted(prev(), "ghost-bot", "nope", null);
    expect(r.sessionsByBot["ghost-bot"]).toEqual([]);
    const again = applySessionDeleted(prev(), "bot-1", "nope", null);
    expect(ids(again.sessionsByBot["bot-1"])).toEqual(["main", "t1", "t2"]);
  });
});

describe("addSessionIfAbsent", () => {
  it("appends a new thread and keeps an existing one untouched", () => {
    const prev: SessionsByBot = deepFreeze({ "bot-1": [session("main", { kind: "main" })] });
    const once = addSessionIfAbsent(prev, session("bg"));
    expect(ids(once["bot-1"])).toEqual(["main", "bg"]);
    const twice = addSessionIfAbsent(once, session("bg", { title: "newer" }));
    expect(twice["bot-1"]).toBe(once["bot-1"]);
    expect(twice["bot-1"][1].title).toBe("bg");
  });

  it("creates the list for an unknown bot", () => {
    expect(ids(addSessionIfAbsent({}, session("s", { bot_id: "b2" }))["b2"])).toEqual(["s"]);
  });
});
