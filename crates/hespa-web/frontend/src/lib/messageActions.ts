/** Helpers for per-message actions (fork from here, rewind files to here, edit & resend). */
import type { Checkpoint, TimelineItem } from "@/lib/types";

/**
 * The checkpoint "Rewind to here" restores for the message at `seq`: the first one taken
 * at or after it (checkpoints are captured before each turn, so this is the state right
 * before the next turn changed anything). Same rule as `Checkpoint::for_message`.
 */
export function checkpointForMessage(checkpoints: Checkpoint[], seq: number): Checkpoint | null {
  let best: Checkpoint | null = null;
  for (const cp of checkpoints) {
    if (cp.seq >= seq && (!best || cp.seq < best.seq)) best = cp;
  }
  return best;
}

/** `seq` of the newest user message (the only one "Edit & resend" is offered for). */
export function lastUserSeq(items: TimelineItem[]): number | null {
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.kind === "user") return it.seq;
  }
  return null;
}
