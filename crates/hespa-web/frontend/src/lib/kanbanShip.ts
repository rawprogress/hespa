// Pure helpers for the Kanban ship pipeline state (autopilot review loop, gate integrity).
import type { KanbanShipState } from "./types";

/** Gate-integrity findings the operator has not accepted yet. */
export function openIntegrityFlags(ship: KanbanShipState): string[] {
  const accepted = ship.integrity_accepted ?? [];
  return (ship.integrity_flags ?? []).filter((f) => !accepted.includes(f));
}

/** Pull request feedback collected or with the coder. */
export function feedbackCount(ship: KanbanShipState): number {
  return (ship.pr_feedback?.length ?? 0) + (ship.pr_feedback_sent?.length ?? 0);
}

/** `2 collecting · 1 with the coder · 1 round · 3 answered`, or null without feedback. */
export function feedbackSummary(ship: KanbanShipState): string | null {
  const pending = ship.pr_feedback?.length ?? 0;
  const sent = ship.pr_feedback_sent?.length ?? 0;
  const rounds = ship.pr_feedback_rounds ?? 0;
  if (pending === 0 && sent === 0 && rounds === 0) return null;
  const parts: string[] = [];
  if (pending > 0) parts.push(`${pending} collecting`);
  if (sent > 0) parts.push(`${sent} with the coder`);
  parts.push(`${rounds} round${rounds === 1 ? "" : "s"}`);
  parts.push(`${ship.pr_feedback_replied ?? 0} answered`);
  return parts.join(" · ");
}
