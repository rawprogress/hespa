//! Deliverable Mode: scans final assistant prose for real generated local
//! artifact files (ignoring fenced code blocks, inline code, source code, and
//! sensitive files) so they can be registered under UUIDs and served safely.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use hespa_proto::DeliverableKind;

use crate::context_refs::is_sensitive_path;

/// Metadata for a verified local file matched in assistant prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedDeliverable {
    pub path: PathBuf,
    pub filename: String,
    pub kind: DeliverableKind,
    pub mime_type: &'static str,
    pub size_bytes: u64,
}

/// Scans `assistant_text` (stripping fenced code blocks and inline backtick spans)
/// for existing local artifact files with safe deliverable extensions.
pub fn scan_deliverables(assistant_text: &str, workspace: &Path) -> Vec<ScannedDeliverable> {
    let Ok(canon_workspace) = fs::canonicalize(workspace) else {
        return Vec::new();
    };
    let prose = strip_code_blocks_and_inline_code(assistant_text);
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut results: Vec<ScannedDeliverable> = Vec::new();

    for raw in prose.split_whitespace() {
        let candidate = trim_token_punctuation(raw);
        if candidate.is_empty()
            || candidate.starts_with("http://")
            || candidate.starts_with("https://")
            || candidate.starts_with("ws://")
            || candidate.starts_with("wss://")
            || candidate.contains("://")
        {
            continue;
        }
        // Must look like a file with an extension.
        if !candidate.contains('.') {
            continue;
        }

        let Some((kind, mime_type)) = classify_deliverable_path(candidate) else {
            continue;
        };

        let raw_path = Path::new(candidate);
        if is_sensitive_path(raw_path) {
            continue;
        }

        let resolved = if raw_path.is_absolute() {
            raw_path.to_path_buf()
        } else {
            canon_workspace.join(raw_path)
        };

        let Ok(canonical) = fs::canonicalize(&resolved) else {
            continue;
        };
        if !canonical.starts_with(&canon_workspace)
            || !canonical.is_file()
            || is_sensitive_path(&canonical)
            || is_ignored_workspace_meta_file(&canonical, &canon_workspace)
        {
            continue;
        }
        if !seen_paths.insert(canonical.clone()) {
            continue;
        }

        let size_bytes = fs::metadata(&canonical).map(|m| m.len()).unwrap_or(0);
        let filename = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();

        results.push(ScannedDeliverable {
            path: canonical,
            filename,
            kind,
            mime_type,
            size_bytes,
        });
    }

    results
}

/// Excludes internal harness instruction files, standard repository metadata,
/// and hidden tool directories so mentioning `CLAUDE.md` or `AGENTS.md` in
/// assistant prose never creates noisy Deliverable attachment chips.
fn is_ignored_workspace_meta_file(canonical: &Path, canon_workspace: &Path) -> bool {
    let rel = canonical.strip_prefix(canon_workspace).unwrap_or(canonical);
    for comp in rel.components() {
        if let Some(seg) = comp.as_os_str().to_str() {
            let lower = seg.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                ".git" | ".agents" | ".claude" | ".gemini" | "node_modules" | "target"
            ) {
                return true;
            }
        }
    }
    let Some(name) = canonical.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "claude.md"
            | "agents.md"
            | "gemini.md"
            | "readme.md"
            | "changelog.md"
            | "license.md"
            | "contributing.md"
            | "security.md"
            | "package.json"
            | "package-lock.json"
            | "tsconfig.json"
            | "cargo.toml"
            | "cargo.lock"
            | ".hespa.toml"
    )
}

/// Maps safe deliverable file extensions to `(DeliverableKind, mime_type)`.
/// Explicitly excludes source code extensions (`.rs`, `.py`, `.js`, `.ts`, `.sh`, etc.).
pub fn classify_deliverable_path(path_str: &str) -> Option<(DeliverableKind, &'static str)> {
    let lower = path_str.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return Some((DeliverableKind::Archive, "application/gzip"));
    }

    let ext = Path::new(&lower).extension()?.to_str()?;
    match ext {
        // Images
        "png" => Some((DeliverableKind::Image, "image/png")),
        "jpg" | "jpeg" => Some((DeliverableKind::Image, "image/jpeg")),
        "webp" => Some((DeliverableKind::Image, "image/webp")),
        "gif" => Some((DeliverableKind::Image, "image/gif")),
        "svg" => Some((DeliverableKind::Image, "image/svg+xml")),
        // Documents
        "pdf" => Some((DeliverableKind::Document, "application/pdf")),
        "docx" => Some((
            DeliverableKind::Document,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        )),
        "doc" => Some((DeliverableKind::Document, "application/msword")),
        "pptx" => Some((
            DeliverableKind::Document,
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        )),
        "ppt" => Some((DeliverableKind::Document, "application/vnd.ms-powerpoint")),
        "md" => Some((DeliverableKind::Document, "text/markdown; charset=utf-8")),
        "txt" => Some((DeliverableKind::Document, "text/plain; charset=utf-8")),
        "rtf" => Some((DeliverableKind::Document, "application/rtf")),
        // Data
        "csv" => Some((DeliverableKind::Data, "text/csv; charset=utf-8")),
        "tsv" => Some((
            DeliverableKind::Data,
            "text/tab-separated-values; charset=utf-8",
        )),
        "xlsx" => Some((
            DeliverableKind::Data,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        )),
        "xls" => Some((DeliverableKind::Data, "application/vnd.ms-excel")),
        "json" => Some((DeliverableKind::Data, "application/json")),
        "yaml" | "yml" => Some((DeliverableKind::Data, "application/yaml")),
        "xml" => Some((DeliverableKind::Data, "application/xml")),
        "parquet" => Some((DeliverableKind::Data, "application/octet-stream")),
        // Archives
        "zip" => Some((DeliverableKind::Archive, "application/zip")),
        "tar" => Some((DeliverableKind::Archive, "application/x-tar")),
        "gz" => Some((DeliverableKind::Archive, "application/gzip")),
        "7z" => Some((DeliverableKind::Archive, "application/x-7z-compressed")),
        // Audio
        "mp3" => Some((DeliverableKind::Audio, "audio/mpeg")),
        "wav" => Some((DeliverableKind::Audio, "audio/wav")),
        "ogg" => Some((DeliverableKind::Audio, "audio/ogg")),
        "m4a" => Some((DeliverableKind::Audio, "audio/mp4")),
        "flac" => Some((DeliverableKind::Audio, "audio/flac")),
        // Video
        "mp4" => Some((DeliverableKind::Video, "video/mp4")),
        "webm" => Some((DeliverableKind::Video, "video/webm")),
        "mov" => Some((DeliverableKind::Video, "video/quicktime")),
        "mkv" => Some((DeliverableKind::Video, "video/x-matroska")),
        _ => None,
    }
}

/// Strips fenced Markdown code blocks (`` ```...``` ``) and inline backtick spans (`` `...` ``).
fn strip_code_blocks_and_inline_code(input: &str) -> String {
    let mut without_fences = String::with_capacity(input.len());
    let mut in_fence = false;
    for line in input.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            without_fences.push('\n');
            continue;
        }
        if !in_fence {
            without_fences.push_str(line);
            without_fences.push('\n');
        }
    }

    let mut out = String::with_capacity(without_fences.len());
    let mut in_backtick = false;
    for ch in without_fences.chars() {
        if ch == '`' {
            in_backtick = !in_backtick;
            out.push(' ');
        } else if !in_backtick {
            out.push(ch);
        }
    }
    out
}

fn trim_token_punctuation(raw: &str) -> &str {
    // Handle Markdown link syntax `[label](path)` by extracting the parenthesized path if present.
    let s = if let Some(idx) = raw.find("](") {
        &raw[idx + 2..]
    } else {
        raw
    };
    s.trim_matches(|c: char| {
        matches!(
            c,
            '(' | ')'
                | '['
                | ']'
                | '<'
                | '>'
                | '"'
                | '\''
                | ','
                | ';'
                | ':'
                | '!'
                | '?'
                | '*'
                | '_'
        )
    })
    .trim_end_matches('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_real_deliverables_and_ignores_code_blocks_source_and_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();

        let chart = ws.join("chart.png");
        let report = ws.join("report.pdf");
        let code_in_fence = ws.join("fenced.pdf");
        let code_inline = ws.join("inline.csv");
        let rust_src = ws.join("main.rs");
        let secret_dir = ws.join(".ssh");
        fs::create_dir_all(&secret_dir).unwrap();
        let secret_txt = secret_dir.join("notes.txt");

        fs::write(&chart, b"png-bytes").unwrap();
        fs::write(&report, b"pdf-bytes").unwrap();
        fs::write(&code_in_fence, b"fenced").unwrap();
        fs::write(&code_inline, b"a,b\n1,2\n").unwrap();
        fs::write(&rust_src, b"fn main() {}").unwrap();
        fs::write(&secret_txt, b"private").unwrap();

        let reply = format!(
            "Generated chart at {} and report at report.pdf.\n\
             Also touched main.rs and .ssh/notes.txt and `inline.csv`.\n\
             ```bash\n\
             open fenced.pdf\n\
             ```\n\
             Missing file missing.pdf should be ignored.",
            chart.display()
        );

        let found = scan_deliverables(&reply, ws);
        let names: Vec<&str> = found.iter().map(|d| d.filename.as_str()).collect();
        assert_eq!(names, vec!["chart.png", "report.pdf"]);
        assert_eq!(found[0].kind, DeliverableKind::Image);
        assert_eq!(found[0].mime_type, "image/png");
        assert_eq!(found[1].kind, DeliverableKind::Document);
        assert_eq!(found[1].mime_type, "application/pdf");
    }

    #[test]
    fn scan_deliverables_jails_paths_strictly_inside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        fs::create_dir_all(&ws).unwrap();

        let inside = ws.join("ok.pdf");
        let outside = tmp.path().join("host-secret.pdf");
        fs::write(&inside, b"inside").unwrap();
        fs::write(&outside, b"outside").unwrap();

        #[cfg(unix)]
        {
            let escape_link = ws.join("escape.pdf");
            std::os::unix::fs::symlink(&outside, &escape_link).unwrap();
        }

        let reply = format!(
            "Look at ok.pdf, ../host-secret.pdf, {}, and escape.pdf.",
            outside.display()
        );
        let found = scan_deliverables(&reply, &ws);
        let names: Vec<&str> = found.iter().map(|d| d.filename.as_str()).collect();
        assert_eq!(names, vec!["ok.pdf"]);
    }

    #[test]
    fn scan_deliverables_ignores_harness_instruction_and_repo_meta_files() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();

        fs::write(ws.join("CLAUDE.md"), b"# bot rules").unwrap();
        fs::write(ws.join("AGENTS.md"), b"# agent rules").unwrap();
        fs::write(ws.join("README.md"), b"# readme").unwrap();
        fs::write(ws.join("package.json"), b"{}").unwrap();
        fs::create_dir_all(ws.join(".agents/skills/demo")).unwrap();
        fs::write(ws.join(".agents/skills/demo/SKILL.md"), b"# skill").unwrap();
        fs::write(ws.join("summary-report.md"), b"# real deliverable").unwrap();

        let reply = "Ich passe CLAUDE.md, AGENTS.md, README.md, package.json und .agents/skills/demo/SKILL.md an. Den fertigen Bericht findest du in summary-report.md.";
        let found = scan_deliverables(reply, ws);
        let names: Vec<&str> = found.iter().map(|d| d.filename.as_str()).collect();
        assert_eq!(names, vec!["summary-report.md"]);
    }
}
