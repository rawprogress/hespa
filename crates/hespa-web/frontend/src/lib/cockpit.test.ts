import { describe, expect, it } from "vitest";
import {
  ACTED_SUPPRESS_MS,
  hideActedItems,
  mergeLocal,
  missionTotal,
  needsYouKey,
  normalizeMission,
  normalizeNeedsYou,
  removeNeedsYouItem,
  shippingChecksLabel,
  shippingCiRound,
  sortNeedsYou,
} from "./cockpit";
import { deepFreeze, needsYouItem } from "./testFixtures";
import type { NeedsYouItem, NeedsYouSnapshot } from "./types";

const ids = (items: NeedsYouItem[]) => items.map((i) => (i.host ? `${i.host}/${i.id}` : i.id));

function snap(items: NeedsYouItem[], extra: Partial<NeedsYouSnapshot> = {}): NeedsYouSnapshot {
  return { items, hosts: [], truncated: 0, generated_at: "2026-01-01T00:00:00Z", ...extra };
}

describe("normalizeNeedsYou", () => {
  it("rejects non-objects", () => {
    expect(normalizeNeedsYou(null)).toBeNull();
    expect(normalizeNeedsYou("x")).toBeNull();
    expect(normalizeNeedsYou(undefined)).toBeNull();
  });

  it("fills missing item fields and snapshot defaults", () => {
    const raw = deepFreeze({
      items: [{ id: "a", kind: "permission", urgency: "high", title: "t", created_at: "x" }],
    });
    const s = normalizeNeedsYou(raw);
    expect(s?.items[0]).toMatchObject({ id: "a", bot_name: "", detail: "", actions: [] });
    expect(s?.hosts).toEqual([]);
    expect(s?.truncated).toBe(0);
    expect(typeof s?.generated_at).toBe("string");
  });

  it("keeps valid fields and ignores malformed collections", () => {
    const s = normalizeNeedsYou({
      items: "nope",
      hosts: [{ name: "h", connected: true, count: 1 }],
      truncated: 3,
      generated_at: "g",
    });
    expect(s).toEqual({
      items: [],
      hosts: [{ name: "h", connected: true, count: 1 }],
      truncated: 3,
      generated_at: "g",
    });
    expect(normalizeNeedsYou({ truncated: "7" })?.truncated).toBe(0);
  });
});

describe("normalizeMission", () => {
  it("defaults every section to an empty list", () => {
    expect(normalizeMission(null)).toBeNull();
    const m = normalizeMission({ turns: [{ session_id: "s" }], goals: "bad", generated_at: "g" });
    expect(m).toEqual({
      turns: [{ session_id: "s" }],
      goals: [],
      loops: [],
      jobs: [],
      kanban: [],
      background: [],
      waiting: [],
      shipping: [],
      generated_at: "g",
    });
  });
});

describe("sortNeedsYou", () => {
  it("orders by urgency, then oldest first, then id, without mutating", () => {
    const items = deepFreeze([
      needsYouItem("n2", { urgency: "normal", created_at: "2026-01-02T00:00:00Z" }),
      needsYouItem("low", { urgency: "low", created_at: "2025-01-01T00:00:00Z" }),
      needsYouItem("n1b", { urgency: "normal", created_at: "2026-01-01T00:00:00Z" }),
      needsYouItem("n1a", { urgency: "normal", created_at: "2026-01-01T00:00:00Z" }),
      needsYouItem("high", { urgency: "high", created_at: "2026-02-01T00:00:00Z" }),
    ]);
    expect(ids(sortNeedsYou(items))).toEqual(["high", "n1a", "n1b", "n2", "low"]);
    expect(items[0].id).toBe("n2");
  });
});

describe("needsYouKey", () => {
  it("distinguishes the same id on different hosts", () => {
    expect(needsYouKey({ id: "a" })).toBe(needsYouKey({ id: "a", host: null }));
    expect(needsYouKey({ id: "a", host: "peer" })).not.toBe(needsYouKey({ id: "a" }));
  });
});

describe("mergeLocal", () => {
  it("uses the local snapshot when there is none yet", () => {
    const local = snap([needsYouItem("a")]);
    expect(mergeLocal(null, local)).toBe(local);
  });

  it("replaces local items and keeps remote items and host statuses", () => {
    const hosts = [{ name: "peer", connected: true, count: 1 }];
    const prev = deepFreeze(
      snap(
        [
          needsYouItem("old-local"),
          needsYouItem("r1", { host: "peer", urgency: "high", created_at: "2026-01-05T00:00:00Z" }),
        ],
        { hosts, truncated: 9, generated_at: "old" }
      )
    );
    const local = deepFreeze(
      snap(
        [
          needsYouItem("new-local", { created_at: "2026-01-01T00:00:00Z" }),
          // A host-tagged item in a local push is ignored: remote items come only from `prev`.
          needsYouItem("stray", { host: "peer" }),
        ],
        { truncated: 1, generated_at: "new" }
      )
    );
    const merged = mergeLocal(prev, local);
    expect(ids(merged.items)).toEqual(["peer/r1", "new-local"]);
    expect(merged.hosts).toBe(hosts);
    expect(merged.truncated).toBe(1);
    expect(merged.generated_at).toBe("new");
    expect(ids(prev.items)).toEqual(["old-local", "peer/r1"]);
  });

  it("is idempotent for the same local push", () => {
    const prev = snap([needsYouItem("r", { host: "peer" })]);
    const local = snap([needsYouItem("a"), needsYouItem("b")]);
    const once = mergeLocal(prev, local);
    expect(mergeLocal(once, local)).toEqual(once);
  });
});

describe("removeNeedsYouItem", () => {
  it("removes by host-aware key and keeps null snapshots", () => {
    const s = deepFreeze(snap([needsYouItem("a"), needsYouItem("a", { host: "peer" })]));
    expect(ids(removeNeedsYouItem(s, needsYouKey({ id: "a" }))?.items ?? [])).toEqual(["peer/a"]);
    expect(ids(removeNeedsYouItem(s, needsYouKey({ id: "a", host: "peer" }))?.items ?? [])).toEqual([
      "a",
    ]);
    expect(removeNeedsYouItem(s, needsYouKey({ id: "ghost" }))?.items).toEqual(s.items);
    expect(removeNeedsYouItem(null, "x")).toBeNull();
    expect(s.items).toHaveLength(2);
  });
});

describe("hideActedItems", () => {
  const s = deepFreeze(snap([needsYouItem("a"), needsYouItem("b"), needsYouItem("a", { host: "peer" })]));

  it("returns the snapshot unchanged when nothing is in flight", () => {
    expect(hideActedItems(s, new Map(), 0)).toBe(s);
  });

  it("hides answered items until the suppression window expires", () => {
    const acted = new Map([[needsYouKey({ id: "a" }), 1_000]]);
    const hidden = hideActedItems(s, acted, 1_000 + ACTED_SUPPRESS_MS);
    expect(ids(hidden.items)).toEqual(["b", "peer/a"]);
    expect(acted.size).toBe(1);

    const expired = hideActedItems(s, acted, 1_000 + ACTED_SUPPRESS_MS + 1);
    expect(ids(expired.items)).toEqual(["a", "b", "peer/a"]);
    expect(acted.size).toBe(0);
    expect(s.items).toHaveLength(3);
  });

  it("honours a custom ttl", () => {
    const acted = new Map([[needsYouKey({ id: "b" }), 0]]);
    expect(ids(hideActedItems(s, acted, 50, 10).items)).toEqual(["a", "b", "peer/a"]);
  });
});


describe("Mission Control awaiting-CI rows", () => {
  it("normalizes partial ship state from the daemon and counts the rows", () => {
    const mission = normalizeMission({
      shipping: [
        {
          task_id: "t1",
          board: "default",
          title: "Add OAuth login",
          pr_url: "https://example.com/acme/app/pull/42",
          ship: { pr_number: 42, ci: "failing", failing_checks: ["test", "lint"], ci_fix_rounds: 1 },
          updated_at: "2026-12-10T08:00:00Z",
        },
      ],
    });
    expect(mission).not.toBeNull();
    if (!mission) return;
    const row = mission.shipping[0];
    expect(row.bot_name).toBe("");
    expect(row.ship.pending_checks).toEqual([]);
    expect(row.ship.merge).toBe("none");
    expect(shippingCiRound(row)).toBe(2);
    expect(shippingChecksLabel(row)).toBe("failing: test, lint");
    expect(missionTotal(mission)).toBe(1);
  });

  it("treats snapshots from older daemons as having no awaiting-CI rows", () => {
    const mission = normalizeMission({ turns: [] });
    expect(mission?.shipping).toEqual([]);
  });

  it("labels pending and passing checks", () => {
    const base = normalizeMission({
      shipping: [{ task_id: "t", board: "b", title: "x", ship: { ci: "pending", pending_checks: ["a", "b"] }, updated_at: "" }],
    });
    const row = base?.shipping[0];
    expect(row && shippingChecksLabel(row)).toBe("pending (2)");
    if (row) expect(shippingChecksLabel({ ...row, ship: { ...row.ship, ci: "passing" } })).toBe("passing");
  });
});
