import { describe, expect, it } from "vitest";
import { MAX_JOB_RUNS, mergeJobRuns, upsertJobRun } from "./jobRuns";
import { deepFreeze, jobRun } from "./testFixtures";
import type { JobRun } from "./types";

const ids = (list: JobRun[]) => list.map((r) => r.id);
const at = (day: number) => `2026-01-${String(day).padStart(2, "0")}T00:00:00Z`;

describe("mergeJobRuns", () => {
  const prev = deepFreeze([
    jobRun("a1", "A", at(3)),
    jobRun("b1", "B", at(2)),
    jobRun("a0", "A", at(1)),
  ]);

  it("replaces the whole history when no job id is given", () => {
    const runs = [jobRun("x", "X", at(9))];
    expect(mergeJobRuns(prev, runs, null)).toBe(runs);
    expect(mergeJobRuns(prev, runs, undefined)).toBe(runs);
    expect(mergeJobRuns(prev, runs, "")).toBe(runs);
  });

  it("replaces only the given routine's runs and sorts newest first", () => {
    const next = mergeJobRuns(prev, [jobRun("a2", "A", at(5)), jobRun("a9", "A", at(1))], "A");
    expect(ids(next)).toEqual(["a2", "b1", "a9"]);
    expect(ids(prev)).toEqual(["a1", "b1", "a0"]);
  });

  it("drops a routine's runs when the reply is empty", () => {
    expect(ids(mergeJobRuns(prev, [], "A"))).toEqual(["b1"]);
  });

  it("caps the merged history", () => {
    const many = Array.from({ length: MAX_JOB_RUNS + 20 }, (_, i) =>
      jobRun(`r${i}`, "A", new Date(Date.UTC(2026, 1, 1) + i * 60_000).toISOString())
    );
    const next = mergeJobRuns(prev, many, "A");
    expect(next).toHaveLength(MAX_JOB_RUNS);
    expect(next[0].id).toBe(`r${MAX_JOB_RUNS + 19}`);
    // The other routine's older run falls off the end.
    expect(ids(next)).not.toContain("b1");
  });
});

describe("upsertJobRun", () => {
  it("adds a new run and keeps newest first", () => {
    const prev = deepFreeze([jobRun("r5", "A", at(5)), jobRun("r3", "A", at(3))]);
    expect(ids(upsertJobRun(prev, jobRun("r7", "A", at(7))))).toEqual(["r7", "r5", "r3"]);
    expect(ids(upsertJobRun(prev, jobRun("r4", "A", at(4))))).toEqual(["r5", "r4", "r3"]);
    expect(ids(upsertJobRun(prev, jobRun("r1", "B", at(1))))).toEqual(["r5", "r3", "r1"]);
    expect(ids(prev)).toEqual(["r5", "r3"]);
  });

  it("replaces a running run with its final state (idempotent)", () => {
    const prev = deepFreeze([jobRun("r1", "A", at(1), { outcome: "running" })]);
    const done = jobRun("r1", "A", at(1), { outcome: "failed", summary: "boom" });
    const next = upsertJobRun(prev, done);
    expect(next).toEqual([done]);
    expect(upsertJobRun(next, done)).toEqual([done]);
    expect(prev[0].outcome).toBe("running");
  });

  it("caps the history at MAX_JOB_RUNS, dropping the oldest", () => {
    const prev = Array.from({ length: MAX_JOB_RUNS }, (_, i) =>
      jobRun(`r${i}`, "A", new Date(Date.UTC(2026, 0, 1) + i * 60_000).toISOString())
    );
    const next = upsertJobRun(prev, jobRun("new", "A", at(28)));
    expect(next).toHaveLength(MAX_JOB_RUNS);
    expect(next[0].id).toBe("new");
    expect(ids(next)).not.toContain("r0");
  });
});
