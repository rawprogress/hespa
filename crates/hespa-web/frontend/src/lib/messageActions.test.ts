import { describe, expect, it } from "vitest";
import { checkpointForMessage, lastUserSeq } from "@/lib/messageActions";
import type { Checkpoint, TimelineItem } from "@/lib/types";

const cp = (seq: number): Checkpoint => ({
  id: `cp-${seq}`,
  session_id: "s",
  seq,
  git_head: "abc",
  stash_ref: null,
  label: `turn at ${seq}`,
  created_at: "2026-01-01T00:00:00Z",
});

describe("checkpointForMessage", () => {
  it("picks the first checkpoint at or after the message", () => {
    const list = [cp(12), cp(2), cp(7)];
    expect(checkpointForMessage(list, 1)?.seq).toBe(2);
    expect(checkpointForMessage(list, 7)?.seq).toBe(7);
    expect(checkpointForMessage(list, 8)?.seq).toBe(12);
    expect(checkpointForMessage(list, 13)).toBeNull();
    expect(checkpointForMessage([], 1)).toBeNull();
  });
});

describe("lastUserSeq", () => {
  it("finds the newest user message", () => {
    const items: TimelineItem[] = [
      { id: "u-1", kind: "user", seq: 1, text: "a", attachments: [] },
      { id: "a-2", kind: "assistant", seq: 2, text: "b" },
      { id: "u-3", kind: "user", seq: 3, text: "c", attachments: [] },
      { id: "a-4", kind: "assistant", seq: 4, text: "d" },
    ];
    expect(lastUserSeq(items)).toBe(3);
    expect(lastUserSeq([])).toBeNull();
  });
});
