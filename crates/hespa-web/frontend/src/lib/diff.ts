/**
 * File diffs of tool calls: Claude `Edit` / `MultiEdit` / `Write`, Gemini `replace` /
 * `write_file`, Codex `file_change` (unified diffs per file) and ACP edits (mapped to
 * `Edit` by the engine). The TUI renders the same kinds (`hespa-tui/src/app/tool_diff.rs`).
 */
import { computeLineDiff } from "@/lib/markdown";

export type DiffLineKind = "add" | "del" | "ctx" | "hunk";

export interface DiffLine {
  kind: DiffLineKind;
  text: string;
}

/** The change one tool call made to one file. */
export interface FileDiff {
  path: string;
  /** Short description: "edit 2/3", "new file", "overwrite", "deleted", … */
  label: string;
  lines: DiffLine[];
}

export function diffHeading(d: FileDiff): string {
  if (d.path && d.label) return `${d.path} · ${d.label}`;
  return d.path || d.label || "file";
}

export function diffStats(diffs: FileDiff[]): { add: number; del: number } {
  let add = 0;
  let del = 0;
  for (const d of diffs) {
    for (const l of d.lines) {
      if (l.kind === "add") add++;
      else if (l.kind === "del") del++;
    }
  }
  return { add, del };
}

function str(obj: Record<string, unknown>, keys: string[]): string | null {
  for (const k of keys) {
    const v = obj[k];
    if (typeof v === "string") return v;
  }
  return null;
}

function lineDiff(oldStr: string, newStr: string): DiffLine[] {
  return computeLineDiff(oldStr, newStr).map((r) => ({ kind: r.type, text: r.line }));
}

function allLines(text: string, kind: DiffLineKind): DiffLine[] {
  if (!text) return [];
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  if (lines.length > 1 && lines[lines.length - 1] === "") lines.pop();
  return lines.map((t) => ({ kind, text: t }));
}

/** Parses the body of a unified diff (file headers skipped; plain text counts as added). */
export function parseUnifiedDiff(diff: string): DiffLine[] {
  const lines = String(diff || "").replace(/\r\n/g, "\n").split("\n");
  if (lines.length > 1 && lines[lines.length - 1] === "") lines.pop();
  const looksLikeDiff = lines.some((l) => l.startsWith("@@") || l.startsWith("--- ") || l.startsWith("+++ "));
  if (!looksLikeDiff) return allLines(diff, "add");
  const out: DiffLine[] = [];
  for (const l of lines) {
    if (
      l.startsWith("diff --git") ||
      l.startsWith("index ") ||
      l.startsWith("--- ") ||
      l.startsWith("+++ ") ||
      l.startsWith("new file mode") ||
      l.startsWith("deleted file mode") ||
      l.startsWith("\\ No newline")
    ) {
      continue;
    }
    if (l.startsWith("@@")) out.push({ kind: "hunk", text: l });
    else if (l.startsWith("+")) out.push({ kind: "add", text: l.slice(1) });
    else if (l.startsWith("-")) out.push({ kind: "del", text: l.slice(1) });
    else out.push({ kind: "ctx", text: l.startsWith(" ") ? l.slice(1) : l });
  }
  return out;
}

/** "new file" / "overwrite" for a whole-file write, from the tool result when it says so. */
function writeLabel(result: string | null | undefined): string {
  const lower = String(result || "").toLowerCase();
  if (lower.includes("created") || lower.includes("new file")) return "new file";
  if (lower.includes("updated") || lower.includes("overwr")) return "overwrite";
  return "write";
}

/** The file diffs of one tool call (empty when it changed no file). */
export function toolFileDiffs(
  toolName: string,
  input: unknown,
  result?: string | null
): FileDiff[] {
  if (!input || typeof input !== "object" || Array.isArray(input)) return [];
  const obj = input as Record<string, unknown>;
  const name = String(toolName || "").toLowerCase();
  const path = str(obj, ["file_path", "path", "absolute_path", "filename"]) ?? "";

  // MultiEdit: several old -> new edits of one file.
  if (Array.isArray(obj.edits) && (name === "multiedit" || name === "multi_edit" || name.includes("edit"))) {
    const edits = obj.edits as unknown[];
    const out: FileDiff[] = [];
    edits.forEach((e, i) => {
      if (!e || typeof e !== "object") return;
      const eo = e as Record<string, unknown>;
      const oldStr = str(eo, ["old_string"]);
      if (oldStr == null) return;
      out.push({
        path,
        label: `edit ${i + 1}/${edits.length}`,
        lines: lineDiff(oldStr, str(eo, ["new_string"]) ?? ""),
      });
    });
    return out;
  }

  // Edit (Claude, ACP), `replace` (Gemini), `edit_file`, `str_replace`.
  const oldStr = str(obj, ["old_string", "old_str"]);
  const newStr = str(obj, ["new_string", "new_str"]);
  if (oldStr != null && newStr != null) {
    return [{ path, label: oldStr === "" ? "new file" : "", lines: lineDiff(oldStr, newStr) }];
  }

  // Write (Claude), `write_file` / `create_file`: the whole content.
  if (["write", "write_file", "create_file", "writefile"].includes(name)) {
    const content = str(obj, ["content", "file_text"]);
    if (content != null) return [{ path, label: writeLabel(result), lines: allLines(content, "add") }];
  }

  // Codex `file_change`: `{changes: [{path, kind, diff?}]}`.
  if (name === "file_change" && Array.isArray(obj.changes)) {
    const out: FileDiff[] = [];
    for (const c of obj.changes as unknown[]) {
      if (!c || typeof c !== "object") continue;
      const co = c as Record<string, unknown>;
      const p = str(co, ["path"]);
      if (!p) continue;
      const rawKind = co.kind;
      const kind = String(
        typeof rawKind === "string"
          ? rawKind
          : rawKind && typeof rawKind === "object"
            ? (rawKind as Record<string, unknown>).type ?? "update"
            : "update"
      ).toLowerCase();
      const diff = str(co, ["diff", "unified_diff", "content"]) ?? "";
      if (kind === "add" || kind === "create") out.push({ path: p, label: "new file", lines: allLines(diff, "add") });
      else if (kind === "delete" || kind === "remove") out.push({ path: p, label: "deleted", lines: allLines(diff, "del") });
      else out.push({ path: p, label: "", lines: parseUnifiedDiff(diff) });
    }
    return out;
  }

  return [];
}

/**
 * Fingerprint of a file patch for "seen" marks in diff reviews: FNV-1a 64 over its UTF-8
 * bytes as 16 hex digits (same as `hespa_proto::review_patch_fingerprint`).
 */
export function patchFingerprint(patch: string): string {
  const bytes = new TextEncoder().encode(patch);
  let hash = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (const b of bytes) {
    hash ^= BigInt(b);
    hash = (hash * prime) & mask;
  }
  return hash.toString(16).padStart(16, "0");
}
