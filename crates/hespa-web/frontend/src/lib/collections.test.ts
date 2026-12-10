import { describe, expect, it } from "vitest";
import {
  indexBy,
  insertIfAbsent,
  moveToFront,
  omitKey,
  removeById,
  replaceById,
  setOrOmitKey,
  upsertById,
} from "./collections";
import { deepFreeze } from "./testFixtures";

interface Row {
  id: string;
  v: number;
}

const row = (id: string, v = 0): Row => ({ id, v });
const ids = (list: Row[]) => list.map((r) => r.id);

describe("upsertById", () => {
  const list = deepFreeze([row("a", 1), row("b", 2), row("c", 3)]);

  it("replaces an existing entry in place, keeping order", () => {
    const next = upsertById(list, row("b", 20));
    expect(next).toEqual([row("a", 1), row("b", 20), row("c", 3)]);
    expect(list[1].v).toBe(2);
  });

  it("prepends new entries by default and appends on request", () => {
    expect(ids(upsertById(list, row("z")))).toEqual(["z", "a", "b", "c"]);
    expect(ids(upsertById(list, row("z"), "append"))).toEqual(["a", "b", "c", "z"]);
  });

  it("is idempotent for repeated frames", () => {
    const once = upsertById(list, row("z", 9));
    expect(upsertById(once, row("z", 9))).toEqual(once);
    expect(upsertById([], row("a"))).toEqual([row("a")]);
  });
});

describe("replaceById", () => {
  it("replaces known ids and ignores unknown ones", () => {
    const list = deepFreeze([row("a", 1), row("b", 2)]);
    expect(replaceById(list, row("a", 10))).toEqual([row("a", 10), row("b", 2)]);
    expect(replaceById(list, row("x", 1))).toBe(list);
  });
});

describe("insertIfAbsent", () => {
  it("appends new entries and keeps the existing one on duplicates", () => {
    const list = deepFreeze([row("a", 1)]);
    expect(insertIfAbsent(list, row("b", 2))).toEqual([row("a", 1), row("b", 2)]);
    expect(insertIfAbsent(list, row("a", 99))).toBe(list);
  });
});

describe("moveToFront", () => {
  it("puts the item first and drops older copies", () => {
    const list = deepFreeze([row("a"), row("b", 1), row("c")]);
    expect(moveToFront(list, row("b", 2))).toEqual([row("b", 2), row("a"), row("c")]);
    expect(ids(moveToFront(list, row("z")))).toEqual(["z", "a", "b", "c"]);
  });
});

describe("removeById", () => {
  it("removes by id and returns the same list for unknown ids", () => {
    const list = deepFreeze([row("a"), row("b")]);
    expect(ids(removeById(list, "a"))).toEqual(["b"]);
    expect(removeById(list, "zzz")).toBe(list);
    expect(removeById(removeById(list, "a"), "a")).toEqual([row("b")]);
  });
});

describe("omitKey / setOrOmitKey", () => {
  const rec = deepFreeze({ a: 1, b: 2 } as Record<string, number>);

  it("omitKey drops a key without mutating and is a no-op for missing keys", () => {
    expect(omitKey(rec, "a")).toEqual({ b: 2 });
    expect(rec).toEqual({ a: 1, b: 2 });
    expect(omitKey(rec, "zzz")).toBe(rec);
  });

  it("setOrOmitKey sets values and deletes on null / undefined", () => {
    expect(setOrOmitKey(rec, "c", 3)).toEqual({ a: 1, b: 2, c: 3 });
    expect(setOrOmitKey(rec, "a", 10)).toEqual({ a: 10, b: 2 });
    expect(setOrOmitKey(rec, "a", null)).toEqual({ b: 2 });
    expect(setOrOmitKey(rec, "a", undefined)).toEqual({ b: 2 });
    expect(setOrOmitKey(rec, "missing", null)).toBe(rec);
  });

  it("setOrOmitKey keeps falsy non-null values", () => {
    expect(setOrOmitKey(rec, "z", 0)).toEqual({ a: 1, b: 2, z: 0 });
  });
});

describe("indexBy", () => {
  it("indexes by key, later duplicates win", () => {
    const list = deepFreeze([
      { session_id: "s1", n: 1 },
      { session_id: "s2", n: 2 },
      { session_id: "s1", n: 3 },
    ]);
    expect(indexBy(list, (x) => x.session_id)).toEqual({
      s1: { session_id: "s1", n: 3 },
      s2: { session_id: "s2", n: 2 },
    });
    expect(indexBy([], (x: Row) => x.id)).toEqual({});
  });
});
