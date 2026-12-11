//! File diffs of tool calls, shared by the chat transcript preview and the full-output
//! pager: Claude `Edit` / `MultiEdit` / `Write`, Gemini `replace` / `write_file`, Codex
//! `file_change` (unified diffs per file) and ACP edits (mapped to `Edit` by the engine).
//! The Web PWA renders the same kinds (`frontend/src/lib/diff.ts`).

use serde_json::Value;
use similar::{ChangeTag, TextDiff};

/// How one diff line is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Added,
    Removed,
    Context,
    /// `@@ … @@` hunk header of a unified diff.
    Hunk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

/// The change one tool call made to one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    /// Short description: "edit 2/3", "new file", "overwrite", "deleted", …
    pub label: String,
    pub lines: Vec<DiffLine>,
}

impl FileDiff {
    /// Heading for the diff: `path · label`.
    pub fn heading(&self) -> String {
        match (self.path.is_empty(), self.label.is_empty()) {
            (true, true) => "file".to_owned(),
            (true, false) => self.label.clone(),
            (false, true) => self.path.clone(),
            (false, false) => format!("{} · {}", self.path, self.label),
        }
    }
}

fn str_field<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str))
}

fn path_of(input: &Value) -> String {
    str_field(input, &["file_path", "path", "absolute_path", "filename"])
        .unwrap_or_default()
        .to_owned()
}

/// Line diff of `old` -> `new`.
pub fn line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    TextDiff::from_lines(old, new)
        .iter_all_changes()
        .map(|change| DiffLine {
            kind: match change.tag() {
                ChangeTag::Delete => DiffLineKind::Removed,
                ChangeTag::Insert => DiffLineKind::Added,
                ChangeTag::Equal => DiffLineKind::Context,
            },
            text: change.to_string_lossy().trim_end_matches('\n').to_owned(),
        })
        .collect()
}

fn all_lines(text: &str, kind: DiffLineKind) -> Vec<DiffLine> {
    text.lines()
        .map(|l| DiffLine {
            kind,
            text: l.to_owned(),
        })
        .collect()
}

/// Parses the body of a unified diff (file headers are skipped; text without any diff
/// markup is shown as added content).
pub fn parse_unified_diff(diff: &str) -> Vec<DiffLine> {
    let looks_like_diff = diff
        .lines()
        .any(|l| l.starts_with("@@") || l.starts_with("--- ") || l.starts_with("+++ "));
    if !looks_like_diff {
        return all_lines(diff, DiffLineKind::Added);
    }
    diff.lines()
        .filter(|l| {
            !(l.starts_with("diff --git")
                || l.starts_with("index ")
                || l.starts_with("--- ")
                || l.starts_with("+++ ")
                || l.starts_with("new file mode")
                || l.starts_with("deleted file mode")
                || l.starts_with("\\ No newline"))
        })
        .map(|l| {
            if l.starts_with("@@") {
                DiffLine {
                    kind: DiffLineKind::Hunk,
                    text: l.to_owned(),
                }
            } else if let Some(rest) = l.strip_prefix('+') {
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: rest.to_owned(),
                }
            } else if let Some(rest) = l.strip_prefix('-') {
                DiffLine {
                    kind: DiffLineKind::Removed,
                    text: rest.to_owned(),
                }
            } else {
                DiffLine {
                    kind: DiffLineKind::Context,
                    text: l.strip_prefix(' ').unwrap_or(l).to_owned(),
                }
            }
        })
        .collect()
}

/// "new file" / "overwrite" for a whole-file write, judged from the tool result when it
/// says so (Claude Code: "File created successfully…" / "…has been updated…").
fn write_label(result: Option<&str>) -> &'static str {
    let lower = result.unwrap_or_default().to_lowercase();
    if lower.contains("created") || lower.contains("new file") {
        "new file"
    } else if lower.contains("updated") || lower.contains("overwr") {
        "overwrite"
    } else {
        "write"
    }
}

/// The file diffs of one tool call (empty when it changed no file).
pub fn tool_file_diffs(tool_name: &str, input: &Value, result: Option<&str>) -> Vec<FileDiff> {
    let name = tool_name.to_ascii_lowercase();
    let path = path_of(input);

    // MultiEdit: several `old_string` -> `new_string` edits of one file.
    if let Some(edits) = input.get("edits").and_then(Value::as_array)
        && (name == "multiedit" || name == "multi_edit" || name.contains("edit"))
    {
        let total = edits.len();
        return edits
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let old = str_field(e, &["old_string"])?;
                let new = str_field(e, &["new_string"]).unwrap_or_default();
                Some(FileDiff {
                    path: path.clone(),
                    label: format!("edit {}/{total}", i + 1),
                    lines: line_diff(old, new),
                })
            })
            .collect();
    }

    // Edit (Claude, ACP), `replace` (Gemini), `edit_file`, `str_replace`.
    if let (Some(old), Some(new)) = (
        str_field(input, &["old_string", "old_str"]),
        str_field(input, &["new_string", "new_str"]),
    ) {
        let label = if old.is_empty() { "new file" } else { "" };
        return vec![FileDiff {
            path,
            label: label.to_owned(),
            lines: line_diff(old, new),
        }];
    }

    // Write (Claude), `write_file` / `create_file` (Gemini and others): whole content.
    if matches!(
        name.as_str(),
        "write" | "write_file" | "create_file" | "writefile"
    ) && let Some(content) = str_field(input, &["content", "file_text"])
    {
        return vec![FileDiff {
            path,
            label: write_label(result).to_owned(),
            lines: all_lines(content, DiffLineKind::Added),
        }];
    }

    // Codex `file_change`: `{changes: [{path, kind, diff?}]}`.
    if name == "file_change"
        && let Some(changes) = input.get("changes").and_then(Value::as_array)
    {
        return changes
            .iter()
            .filter_map(|c| {
                let path = str_field(c, &["path"])?.to_owned();
                let kind = c
                    .get("kind")
                    .and_then(|k| k.as_str().or_else(|| str_field(k, &["type"])))
                    .unwrap_or("update")
                    .to_ascii_lowercase();
                let diff = str_field(c, &["diff", "unified_diff", "content"]).unwrap_or_default();
                let (label, lines) = match kind.as_str() {
                    "add" | "create" => ("new file", all_lines(diff, DiffLineKind::Added)),
                    "delete" | "remove" => ("deleted", all_lines(diff, DiffLineKind::Removed)),
                    _ => ("", parse_unified_diff(diff)),
                };
                Some(FileDiff {
                    path,
                    label: label.to_owned(),
                    lines,
                })
            })
            .collect();
    }

    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(d: &FileDiff) -> Vec<DiffLineKind> {
        d.lines.iter().map(|l| l.kind).collect()
    }

    #[test]
    fn edit_multiedit_write_codex_and_gemini_tools_become_file_diffs() {
        let edit = tool_file_diffs(
            "Edit",
            &json!({"file_path": "a.rs", "old_string": "x\ny", "new_string": "x\nz"}),
            None,
        );
        assert_eq!(edit.len(), 1);
        assert_eq!(edit[0].heading(), "a.rs");
        assert_eq!(
            kinds(&edit[0]),
            [
                DiffLineKind::Context,
                DiffLineKind::Removed,
                DiffLineKind::Added
            ]
        );

        let multi = tool_file_diffs(
            "MultiEdit",
            &json!({"file_path": "b.rs", "edits": [
                {"old_string": "a", "new_string": "b"},
                {"old_string": "c", "new_string": "d"}
            ]}),
            None,
        );
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[1].heading(), "b.rs · edit 2/2");

        let write = tool_file_diffs(
            "Write",
            &json!({"file_path": "c.txt", "content": "one\ntwo\n"}),
            Some("File created successfully at: c.txt"),
        );
        assert_eq!(write[0].label, "new file");
        assert_eq!(write[0].lines.len(), 2);
        let overwrite = tool_file_diffs(
            "Write",
            &json!({"file_path": "c.txt", "content": "x"}),
            Some("The file c.txt has been updated."),
        );
        assert_eq!(overwrite[0].label, "overwrite");

        let gemini = tool_file_diffs(
            "replace",
            &json!({"file_path": "d.py", "old_string": "a", "new_string": "b"}),
            None,
        );
        assert_eq!(gemini.len(), 1);
        let gemini_write = tool_file_diffs(
            "write_file",
            &json!({"file_path": "e.py", "content": "print(1)"}),
            None,
        );
        assert_eq!(gemini_write[0].label, "write");

        let codex = tool_file_diffs(
            "file_change",
            &json!({"changes": [
                {"path": "src/lib.rs", "kind": "update", "diff": "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn a() {}\n-fn b() {}\n+fn c() {}\n"},
                {"path": "new.txt", "kind": {"type": "add"}, "diff": "hi\n"},
                {"path": "old.txt", "kind": "delete"}
            ]}),
            None,
        );
        assert_eq!(codex.len(), 3);
        assert_eq!(
            kinds(&codex[0]),
            [
                DiffLineKind::Hunk,
                DiffLineKind::Context,
                DiffLineKind::Removed,
                DiffLineKind::Added
            ]
        );
        assert_eq!(codex[0].lines[3].text, "fn c() {}");
        assert_eq!(codex[1].heading(), "new.txt · new file");
        assert_eq!(codex[2].label, "deleted");

        assert!(tool_file_diffs("Bash", &json!({"command": "ls"}), None).is_empty());
        assert!(tool_file_diffs("file_change", &json!({}), None).is_empty());
    }
}
