import { describe, expect, it } from "vitest";
import {
  type SelectedKanbanTask,
  applyKanbanTaskDeleted,
  applyKanbanTaskUpdated,
  countOpenKanbanTasks,
  dropSelectedKanbanTask,
  parseKanbanContracts,
  syncSelectedKanbanTask,
} from "./kanbanState";
import { deepFreeze, kanbanTask } from "./testFixtures";
import type { KanbanTask } from "./types";

const ids = (list: KanbanTask[]) => list.map((t) => t.id);

describe("countOpenKanbanTasks", () => {
  it("counts everything except done and archived", () => {
    const tasks = [
      kanbanTask("a", { status: "todo" }),
      kanbanTask("b", { status: "running" }),
      kanbanTask("c", { status: "review" }),
      kanbanTask("d", { status: "blocked" }),
      kanbanTask("e", { status: "awaiting_ci" }),
      kanbanTask("f", { status: "done" }),
      kanbanTask("g", { status: "archived" }),
    ];
    expect(countOpenKanbanTasks(tasks)).toBe(5);
    expect(countOpenKanbanTasks([])).toBe(0);
  });
});

describe("applyKanbanTaskUpdated", () => {
  const board = () => deepFreeze([kanbanTask("a"), kanbanTask("b"), kanbanTask("c")]);

  it("replaces a known task in place", () => {
    const prev = board();
    const next = applyKanbanTaskUpdated(prev, kanbanTask("b", { status: "running", title: "B" }));
    expect(ids(next)).toEqual(["a", "b", "c"]);
    expect(next[1]).toMatchObject({ status: "running", title: "B" });
    expect(prev[1].status).toBe("todo");
  });

  it("adds a new task at the top", () => {
    expect(ids(applyKanbanTaskUpdated(board(), kanbanTask("z")))).toEqual(["z", "a", "b", "c"]);
    expect(ids(applyKanbanTaskUpdated([], kanbanTask("z")))).toEqual(["z"]);
  });

  it("is idempotent for duplicate frames and applies updates in order", () => {
    const t1 = kanbanTask("z", { status: "running", updated_at: "1" });
    const t2 = kanbanTask("z", { status: "done", updated_at: "2" });
    const once = applyKanbanTaskUpdated(board(), t1);
    expect(applyKanbanTaskUpdated(once, t1)).toEqual(once);
    const final = applyKanbanTaskUpdated(once, t2);
    expect(final).toHaveLength(4);
    expect(final[0].status).toBe("done");
    expect(countOpenKanbanTasks(final)).toBe(3);
  });
});

describe("applyKanbanTaskDeleted", () => {
  it("removes the task and ignores unknown or repeated deletes", () => {
    const prev = deepFreeze([kanbanTask("a"), kanbanTask("b")]);
    const next = applyKanbanTaskDeleted(prev, "a");
    expect(ids(next)).toEqual(["b"]);
    expect(ids(prev)).toEqual(["a", "b"]);
    expect(applyKanbanTaskDeleted(prev, "ghost")).toBe(prev);
    expect(applyKanbanTaskDeleted(next, "a")).toBe(next);
  });
});

describe("selected task detail", () => {
  const selected: SelectedKanbanTask = deepFreeze({
    task: kanbanTask("a"),
    comments: [{ id: "c1" } as unknown as SelectedKanbanTask["comments"][number]],
  });

  it("syncs the open detail with an update of the same task, keeping comments", () => {
    const updated = kanbanTask("a", { status: "review" });
    const next = syncSelectedKanbanTask(selected, updated);
    expect(next?.task).toBe(updated);
    expect(next?.comments).toBe(selected.comments);
    expect(selected.task.status).toBe("todo");
  });

  it("ignores updates of other tasks and a closed detail", () => {
    expect(syncSelectedKanbanTask(selected, kanbanTask("b"))).toBe(selected);
    expect(syncSelectedKanbanTask(null, kanbanTask("a"))).toBeNull();
  });

  it("closes the detail only when its task is deleted", () => {
    expect(dropSelectedKanbanTask(selected, "a")).toBeNull();
    expect(dropSelectedKanbanTask(selected, "b")).toBe(selected);
    expect(dropSelectedKanbanTask(null, "a")).toBeNull();
  });
});

describe("parseKanbanContracts", () => {
  it("maps [task_id, contract] pairs, later pairs win", () => {
    expect(
      parseKanbanContracts([
        ["t1", "tests pass"],
        ["t2", "lint clean"],
        ["t1", "ci green"],
      ])
    ).toEqual({ t1: "ci green", t2: "lint clean" });
  });

  it("skips malformed and empty pairs", () => {
    expect(
      parseKanbanContracts([
        ["t1"],
        ["", "orphan"],
        ["t2", ""],
        "nope",
        null,
        ["t3", "ok", "extra"],
      ])
    ).toEqual({ t3: "ok" });
  });

  it("returns an empty map for missing or non-array input", () => {
    expect(parseKanbanContracts(undefined)).toEqual({});
    expect(parseKanbanContracts(null)).toEqual({});
    expect(parseKanbanContracts({ t1: "x" })).toEqual({});
  });
});
