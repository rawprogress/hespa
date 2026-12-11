import type { PersonaSyncReport } from "./types";

/** Mirrors `hespa_proto::PERSONA_NEXT_CONVERSATION_NOTE`. */
export const PERSONA_NEXT_CONVERSATION_NOTE =
  "The new persona applies from the next conversation (/clear or a new thread).";

/** Shown under the persona field of the bot editors. */
export const PERSONA_FIELD_HINT =
  "Written into the bot's persona file (CLAUDE.md, AGENTS.md or GEMINI.md in its workspace). Applies from the next conversation.";

export interface PersonaSyncToast {
  text: string;
  ok: boolean;
  /** A hand-edited file can be fixed with `update_bot { force_persona: true }`. */
  offerOverwrite: boolean;
}

/** One line per persona file the new persona could not be written to (mirrors
 * `PersonaSyncReport::skipped_messages`). */
export function personaSkippedMessages(report: PersonaSyncReport): string[] {
  const out: string[] = [];
  for (const f of report.files) {
    if (f.status === "hand_edited") {
      out.push(
        `${f.file} was edited by hand, so the new persona was not written there. Edit ${f.path} directly, or overwrite its persona text (evolved context and the User Core block are kept).`
      );
    } else if (f.status === "unmanaged") {
      out.push(
        `${f.file} is not managed by Hespa (no Hespa markers), so the new persona was not written there. Edit ${f.path} directly.`
      );
    } else if (f.status === "failed") {
      out.push(`Could not write the new persona to ${f.path}: ${f.detail || "unknown error"}`);
    }
  }
  return out;
}

/** The toast after a `bot_updated` frame that carries a persona report. */
export function personaSyncToast(botName: string, report: PersonaSyncReport): PersonaSyncToast {
  const skipped = personaSkippedMessages(report);
  const offerOverwrite = report.files.some((f) => f.status === "hand_edited");
  if (skipped.length > 0) {
    const more = skipped.length > 1 ? ` (+${skipped.length - 1} more)` : "";
    return { text: `${skipped[0]}${more}`, ok: false, offerOverwrite };
  }
  const changed = report.files.some((f) => f.status === "created" || f.status === "updated");
  return {
    text: changed
      ? `Updated bot ${botName}. ${PERSONA_NEXT_CONVERSATION_NOTE}`
      : `Updated bot ${botName}`,
    ok: true,
    offerOverwrite: false,
  };
}
