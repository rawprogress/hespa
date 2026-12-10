import { describe, expect, it } from "vitest";
import {
  PROMPT_HISTORY_LIMIT,
  appendHistory,
  historyNext,
  historyPrev,
  loadHistory,
  recordPrompt,
} from "./promptHistory";

function memoryStorage() {
  const data = new Map<string, string>();
  return {
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => void data.set(k, v),
  };
}

describe("prompt history", () => {
  it("trims, skips empty and consecutive duplicates, and caps", () => {
    let h: string[] = [];
    h = appendHistory(h, "  first ");
    h = appendHistory(h, "first");
    h = appendHistory(h, "   ");
    h = appendHistory(h, "second");
    h = appendHistory(h, "first");
    expect(h).toEqual(["first", "second", "first"]);
    let big: string[] = [];
    for (let i = 0; i < PROMPT_HISTORY_LIMIT + 5; i++) big = appendHistory(big, `p${i}`);
    expect(big).toHaveLength(PROMPT_HISTORY_LIMIT);
    expect(big[0]).toBe("p5");
  });

  it("persists per session", () => {
    const store = memoryStorage();
    recordPrompt("s1", "hello", store);
    recordPrompt("s2", "other", store);
    recordPrompt("s1", "world", store);
    expect(loadHistory("s1", store)).toEqual(["hello", "world"]);
    expect(loadHistory("s2", store)).toEqual(["other"]);
    store.setItem("hespa-prompt-history:bad", "{not json");
    expect(loadHistory("bad", store)).toEqual([]);
  });

  it("walks back and forward and restores the draft", () => {
    const h = ["one", "two", "three"];
    const a = historyPrev(h, null, "draft");
    expect(a?.text).toBe("three");
    const b = historyPrev(h, a?.cursor ?? null, "three");
    expect(b?.text).toBe("two");
    const c = historyPrev(h, b?.cursor ?? null, "two");
    expect(c?.text).toBe("one");
    expect(historyPrev(h, c?.cursor ?? null, "one")).toBeNull();
    const d = historyNext(h, c?.cursor ?? null);
    expect(d?.text).toBe("two");
    const e = historyNext(h, historyNext(h, d?.cursor ?? null)?.cursor ?? null);
    expect(e).toEqual({ cursor: null, text: "draft" });
    expect(historyNext(h, null)).toBeNull();
    expect(historyPrev([], null, "")).toBeNull();
  });
});
