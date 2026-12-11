import { describe, expect, it } from "vitest";
import { monogram, nameHue } from "./avatar";

describe("bot avatars", () => {
  it("uses the first two letters of the first word", () => {
    expect(monogram("claude-dev")).toBe("Cl");
    expect(monogram("codex-dev")).toBe("Co");
    expect(monogram("ops")).toBe("Op");
    expect(monogram("x")).toBe("X");
    expect(monogram("  ")).toBe("?");
    expect(monogram("Über_bot")).toBe("Üb");
  });

  it("derives a stable hue per name", () => {
    expect(nameHue("claude-dev")).toBe(nameHue("claude-dev"));
    expect(nameHue("claude-dev")).not.toBe(nameHue("codex-dev"));
    const h = nameHue("gemini-research");
    expect(h).toBeGreaterThanOrEqual(0);
    expect(h).toBeLessThan(360);
  });
});
