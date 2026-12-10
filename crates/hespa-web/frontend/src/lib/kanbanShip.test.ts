import { describe, expect, it } from "vitest";
import { feedbackCount, feedbackSummary, openIntegrityFlags } from "./kanbanShip";
import { kanbanTask } from "./testFixtures";
import type { KanbanPrFeedback } from "./types";

const item = (id: number, author: string): KanbanPrFeedback => ({
  id,
  kind: "review_comment",
  author,
  body: "Rename this",
  path: "src/a.rs",
  line: 4,
  received_at: "2026-01-01T00:00:00Z",
});

describe("kanban ship helpers", () => {
  it("lists only integrity findings the operator has not accepted", () => {
    const ship = {
      ...kanbanTask("t").ship,
      integrity_flags: ["Deleted test file `tests/a.rs`", "Changed gate/CI configuration `.hespa.toml`"],
      integrity_accepted: ["Changed gate/CI configuration `.hespa.toml`"],
    };
    expect(openIntegrityFlags(ship)).toEqual(["Deleted test file `tests/a.rs`"]);
    expect(openIntegrityFlags(kanbanTask("u").ship)).toEqual([]);
  });

  it("summarizes collected, handed-over and answered review feedback", () => {
    const empty = kanbanTask("t").ship;
    expect(feedbackSummary(empty)).toBeNull();
    expect(feedbackCount(empty)).toBe(0);
    const ship = {
      ...empty,
      pr_feedback: [item(1, "alice")],
      pr_feedback_sent: [item(2, "bob"), item(3, "bob")],
      pr_feedback_rounds: 1,
      pr_feedback_replied: 4,
    };
    expect(feedbackCount(ship)).toBe(3);
    expect(feedbackSummary(ship)).toBe("1 collecting · 2 with the coder · 1 round · 4 answered");
  });
});
