import { describe, expect, it } from "vitest";
import { isVaultDoc, knowledgeDocLabel, upsertKnowledgeDoc } from "./knowledge";
import type { KnowledgeDoc } from "./types";

const doc = (name: string, content: string, extra: Partial<KnowledgeDoc> = {}): KnowledgeDoc => ({
  name,
  content,
  updated_at: "2026-12-10T08:00:00Z",
  ...extra,
});

describe("knowledge helpers", () => {
  it("labels vault notes without the prefix", () => {
    expect(knowledgeDocLabel("vault:Projects/Plan.md")).toBe("Projects/Plan.md");
    expect(knowledgeDocLabel("api-conventions")).toBe("api-conventions");
  });

  it("detects vault notes by source or prefix", () => {
    expect(isVaultDoc(doc("runbook", ""))).toBe(false);
    expect(isVaultDoc(doc("vault:Plan.md", "", { source: "vault" }))).toBe(true);
    expect(isVaultDoc({ name: "vault:Plan.md" })).toBe(true);
  });

  it("replaces a truncated vault entry with the full document", () => {
    const list = [doc("runbook", "x"), doc("vault:Plan.md", "", { source: "vault", truncated: true })];
    const next = upsertKnowledgeDoc(list, doc("vault:Plan.md", "# Plan", { source: "vault" }));
    expect(next).toHaveLength(2);
    expect(next[1].content).toBe("# Plan");
    expect(next[1].truncated).toBeUndefined();
    expect(upsertKnowledgeDoc(list, doc("new", "y"))).toHaveLength(3);
  });
});
