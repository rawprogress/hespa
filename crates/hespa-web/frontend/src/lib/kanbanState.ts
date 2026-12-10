/**
 * Pure reducers for the Kanban board state driven by the `kanban_board`,
 * `kanban_task_updated`, `kanban_task_deleted` and `kanban_contracts` frames.
 */
import { removeById, upsertById } from "./collections";
import type { KanbanComment, KanbanTask } from "./types";

export interface SelectedKanbanTask {
  task: KanbanTask;
  comments: KanbanComment[];
}

/** Tasks that still count towards the sidebar badge (not `done` / `archived`). */
export function countOpenKanbanTasks(tasks: readonly KanbanTask[]): number {
  return tasks.filter((t) => t.status !== "done" && t.status !== "archived").length;
}

/** `kanban_task_updated`: replaces the task in place, or adds a new task at the top. */
export function applyKanbanTaskUpdated(list: KanbanTask[], task: KanbanTask): KanbanTask[] {
  return upsertById(list, task, "prepend");
}

/** `kanban_task_deleted`: drops the task; unknown ids leave the list unchanged. */
export function applyKanbanTaskDeleted(list: KanbanTask[], taskId: string): KanbanTask[] {
  return removeById(list, taskId);
}

/** Keeps the open task detail in sync with an updated task (comments are kept). */
export function syncSelectedKanbanTask(
  selected: SelectedKanbanTask | null,
  task: KanbanTask
): SelectedKanbanTask | null {
  return selected && selected.task.id === task.id ? { ...selected, task } : selected;
}

/** Closes the open task detail when its task was deleted. */
export function dropSelectedKanbanTask(
  selected: SelectedKanbanTask | null,
  taskId: string
): SelectedKanbanTask | null {
  return selected && selected.task.id === taskId ? null : selected;
}

/** `kanban_contracts`: `[task_id, contract]` pairs to a map; malformed or empty pairs are skipped. */
export function parseKanbanContracts(pairs: unknown): Record<string, string> {
  const map: Record<string, string> = {};
  if (!Array.isArray(pairs)) return map;
  for (const pair of pairs) {
    if (Array.isArray(pair) && pair.length >= 2 && pair[0] && pair[1]) {
      map[String(pair[0])] = String(pair[1]);
    }
  }
  return map;
}
