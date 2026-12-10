import type { ConfigIssue, ConfigIssueKind } from "./types";

export const CONFIG_ISSUE_KIND_LABELS: Record<ConfigIssueKind, string> = {
  unknown_key: "Unknown key",
  invalid: "Invalid",
  newer_version: "Newer version",
  unreadable: "Unreadable",
};

/** `path:line:col` with as much as is known (`ConfigIssue::location`). */
export function configIssueLocation(issue: ConfigIssue): string {
  if (issue.line != null && issue.column != null) return `${issue.file}:${issue.line}:${issue.column}`;
  if (issue.line != null) return `${issue.file}:${issue.line}`;
  return issue.file;
}

/** `1 config problem` / `3 config problems`. */
export function configIssueCount(n: number): string {
  return `${n} config problem${n === 1 ? "" : "s"}`;
}

/** Errors (unparseable or unreadable) sort before warnings, then by location. */
export function sortConfigIssues(issues: ConfigIssue[]): ConfigIssue[] {
  const rank = (k: ConfigIssueKind) => (k === "invalid" || k === "unreadable" ? 0 : 1);
  return [...issues].sort(
    (a, b) =>
      rank(a.kind) - rank(b.kind) ||
      a.file.localeCompare(b.file) ||
      (a.line ?? 0) - (b.line ?? 0)
  );
}
