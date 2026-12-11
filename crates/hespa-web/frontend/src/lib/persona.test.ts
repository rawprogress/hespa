import { describe, expect, it } from "vitest";
import { PERSONA_NEXT_CONVERSATION_NOTE, personaSyncToast } from "./persona";
import type { PersonaFileStatus, PersonaSyncReport } from "./types";

const report = (...files: [string, PersonaFileStatus][]): PersonaSyncReport => ({
  files: files.map(([file, status]) => ({ file, path: `/ws/${file}`, status })),
});

describe("persona sync toast", () => {
  it("says when the new persona applies", () => {
    const t = personaSyncToast("coder", report(["CLAUDE.md", "updated"], ["AGENTS.md", "unchanged"]));
    expect(t.ok).toBe(true);
    expect(t.offerOverwrite).toBe(false);
    expect(t.text).toContain(PERSONA_NEXT_CONVERSATION_NOTE);
  });

  it("warns about hand-edited files with the path and offers the overwrite", () => {
    const t = personaSyncToast(
      "coder",
      report(["CLAUDE.md", "updated"], ["GEMINI.md", "hand_edited"], ["AGENTS.md", "unmanaged"])
    );
    expect(t.ok).toBe(false);
    expect(t.offerOverwrite).toBe(true);
    expect(t.text).toContain("GEMINI.md was edited by hand");
    expect(t.text).toContain("/ws/GEMINI.md");
    expect(t.text).toContain("(+1 more)");
  });

  it("never offers the overwrite for unmanaged files", () => {
    const t = personaSyncToast("coder", report(["AGENTS.md", "unmanaged"]));
    expect(t.ok).toBe(false);
    expect(t.offerOverwrite).toBe(false);
    expect(t.text).toContain("not managed by Hespa");
  });
});
