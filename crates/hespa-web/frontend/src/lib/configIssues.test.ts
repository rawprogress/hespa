import { describe, expect, it } from "vitest";
import { configIssueCount, configIssueLocation, sortConfigIssues } from "./configIssues";
import type { ConfigIssue } from "./types";

const base: ConfigIssue = {
  kind: "unknown_key",
  file: "/cfg/config.toml",
  line: 12,
  column: 1,
  key: "thme",
  message: "unknown key `thme` is ignored",
  suggestion: "theme",
};

describe("config issue helpers", () => {
  it("formats the location with what is known", () => {
    expect(configIssueLocation(base)).toBe("/cfg/config.toml:12:1");
    expect(configIssueLocation({ ...base, column: null })).toBe("/cfg/config.toml:12");
    expect(configIssueLocation({ ...base, file: "bot:coder", line: null, column: null })).toBe("bot:coder");
  });

  it("pluralizes the count", () => {
    expect(configIssueCount(1)).toBe("1 config problem");
    expect(configIssueCount(3)).toBe("3 config problems");
  });

  it("puts errors before warnings, then orders by file and line", () => {
    const sorted = sortConfigIssues([
      { ...base, line: 20 },
      { ...base, kind: "invalid", file: "/z/.hespa.toml", line: 1 },
      { ...base, line: 3 },
    ]);
    expect(sorted.map((i) => `${i.kind}:${i.line}`)).toEqual(["invalid:1", "unknown_key:3", "unknown_key:20"]);
  });
});
