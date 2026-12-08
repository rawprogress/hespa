//! Curated shared knowledge manager backed by plain Markdown files under
//! `<data_dir>/shared/KNOWLEDGE/*.md`.
//!
//! Design invariants:
//! - Human-readable, inspectable Markdown files (zero vector-DB hallucination).
//! - Strict slug validation preventing path traversal.
//! - Hard 32 KB cap per document to keep knowledge concise and bounded.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use hespa_proto::{KnowledgeDoc, KnowledgeHit};

/// Hard maximum size in bytes per curated knowledge document.
pub const KNOWLEDGE_MAX_BYTES: usize = 32 * 1024;

const MAX_HITS_PER_DOC: usize = 3;
const MAX_TOTAL_HITS: usize = 25;
const MAX_SNIPPET_CHARS: usize = 240;

/// Returns `<data_dir>/shared/KNOWLEDGE`.
pub fn knowledge_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("shared").join("KNOWLEDGE")
}

/// Validates and sanitizes a knowledge document name into a safe single-component slug.
/// Rejects path traversal attempts (`/`, `\`, `..`, null bytes) and empty names.
pub fn sanitize_doc_name(raw_name: &str) -> Result<String, String> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return Err("knowledge document name cannot be empty".to_owned());
    }
    if trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(format!(
            "invalid knowledge document name `{trimmed}`: path separators and `..` are forbidden"
        ));
    }

    let without_ext =
        if trimmed.len() >= 3 && trimmed[trimmed.len() - 3..].eq_ignore_ascii_case(".md") {
            &trimmed[..trimmed.len() - 3]
        } else {
            trimmed
        };

    let mut slug = String::with_capacity(without_ext.len());
    let mut prev_dash = false;
    for ch in without_ext.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch.is_whitespace() || ch == '.') && !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        } else if !ch.is_ascii_alphanumeric()
            && ch != '-'
            && ch != '_'
            && !ch.is_whitespace()
            && ch != '.'
        {
            return Err(format!(
                "invalid character `{ch}` in knowledge document name `{trimmed}`"
            ));
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }

    if slug.is_empty() || slug == "." || slug == ".." {
        return Err(format!("invalid knowledge document name `{trimmed}`"));
    }

    // Verify filename is a single normal path component.
    let candidate = PathBuf::from(format!("{slug}.md"));
    let mut comps = candidate.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(slug),
        _ => Err(format!("invalid knowledge document name `{trimmed}`")),
    }
}

/// Lists all Markdown knowledge documents sorted by name.
pub fn list_docs(data_dir: &Path) -> io::Result<Vec<KnowledgeDoc>> {
    let dir = knowledge_dir(data_dir);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut docs = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let content = fs::read_to_string(&path)?;
        let updated_at = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(Utc::now);

        docs.push(KnowledgeDoc {
            name: stem.to_owned(),
            content,
            updated_at,
        });
    }

    docs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(docs)
}

/// Creates or overwrites a knowledge document under `<data_dir>/shared/KNOWLEDGE/<slug>.md`.
pub fn save_doc(data_dir: &Path, name: &str, content: &str) -> Result<KnowledgeDoc, String> {
    let slug = sanitize_doc_name(name)?;
    if content.len() > KNOWLEDGE_MAX_BYTES {
        return Err(format!(
            "knowledge document `{slug}` exceeds {} byte limit (got {} bytes)",
            KNOWLEDGE_MAX_BYTES,
            content.len()
        ));
    }

    let dir = knowledge_dir(data_dir);
    fs::create_dir_all(&dir)
        .map_err(|err| format!("failed creating knowledge directory: {err}"))?;

    let path = dir.join(format!("{slug}.md"));
    if path.parent() != Some(dir.as_path()) {
        return Err("refusing to write outside knowledge directory".to_owned());
    }

    fs::write(&path, content)
        .map_err(|err| format!("failed writing knowledge document `{slug}`: {err}"))?;

    let updated_at = fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(Utc::now);

    Ok(KnowledgeDoc {
        name: slug,
        content: content.to_owned(),
        updated_at,
    })
}

/// Fast case-insensitive line-context search across all curated knowledge documents.
pub fn search_docs(data_dir: &Path, query: &str) -> io::Result<Vec<KnowledgeHit>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let query_lower = trimmed.to_lowercase();
    let terms: Vec<&str> = query_lower.split_whitespace().collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }

    let docs = list_docs(data_dir)?;
    let mut scored: Vec<(u8, KnowledgeHit)> = Vec::new();

    for doc in docs {
        let lines: Vec<&str> = doc.content.lines().collect();
        let name_lower = doc.name.to_lowercase();
        let mut doc_hits = 0usize;
        let mut last_matched_idx: Option<usize> = None;

        for (idx, line) in lines.iter().enumerate() {
            if doc_hits >= MAX_HITS_PER_DOC {
                break;
            }
            let lower = line.to_lowercase();
            let exact = lower.contains(&query_lower);
            let all_terms = !exact && terms.iter().all(|t| lower.contains(t));
            if !exact && !all_terms {
                continue;
            }
            if last_matched_idx.is_some_and(|prev| idx <= prev + 1) {
                continue;
            }
            last_matched_idx = Some(idx);

            let snippet = build_line_context(&lines, idx);
            let priority = if exact { 0 } else { 1 };
            scored.push((
                priority,
                KnowledgeHit {
                    name: doc.name.clone(),
                    snippet,
                },
            ));
            doc_hits += 1;
        }

        // Fallback: match document title or multi-line window if no single line matched.
        if doc_hits == 0 {
            let full_lower = doc.content.to_lowercase();
            let title_match = terms.iter().all(|t| name_lower.contains(t));
            let body_match = terms.iter().all(|t| full_lower.contains(t));
            if title_match || body_match {
                let first_hit_line = lines
                    .iter()
                    .position(|line| {
                        let l = line.to_lowercase();
                        terms.iter().any(|t| l.contains(t))
                    })
                    .unwrap_or(0);
                let snippet = if lines.is_empty() {
                    format!("# {}", doc.name)
                } else {
                    build_line_context(&lines, first_hit_line)
                };
                scored.push((
                    2,
                    KnowledgeHit {
                        name: doc.name,
                        snippet,
                    },
                ));
            }
        }
    }

    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    Ok(scored
        .into_iter()
        .take(MAX_TOTAL_HITS)
        .map(|(_, hit)| hit)
        .collect())
}

fn build_line_context(lines: &[&str], center: usize) -> String {
    let start = center.saturating_sub(1);
    let end = (center + 2).min(lines.len());
    let joined = lines[start..end]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    if joined.chars().count() <= MAX_SNIPPET_CHARS {
        joined
    } else {
        let mut s: String = joined.chars().take(MAX_SNIPPET_CHARS).collect();
        s.push('…');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_list_and_search_knowledge_docs() {
        let tmp = tempfile::tempdir().unwrap();

        assert!(list_docs(tmp.path()).unwrap().is_empty());

        let doc = save_doc(
            tmp.path(),
            "Deploy Playbook.md",
            "# Production Deploys\nAlways run cargo clippy before tagging.\nTailscale MagicDNS host: studio.ts.net\n",
        )
        .unwrap();
        assert_eq!(doc.name, "deploy-playbook");

        save_doc(
            tmp.path(),
            "architecture",
            "# Architecture\nSingle-owner SQLite with WAL and FULLFSYNC.\n",
        )
        .unwrap();

        let docs = list_docs(tmp.path()).unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0].name, "architecture");
        assert_eq!(docs[1].name, "deploy-playbook");

        // Case-insensitive search returns verbatim line context.
        let hits = search_docs(tmp.path(), "TAILSCALE magicdns").unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "deploy-playbook");
        assert!(hits[0].snippet.contains("studio.ts.net"));

        let wal_hits = search_docs(tmp.path(), "fullfsync").unwrap();
        assert_eq!(wal_hits.len(), 1);
        assert_eq!(wal_hits[0].name, "architecture");
    }

    #[test]
    fn path_traversal_and_size_limit_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();

        for bad in [
            "",
            "   ",
            "..",
            "../secret",
            "sub/dir",
            r"sub\dir",
            "foo\0bar",
            "../etc/passwd.md",
            "bad$name",
        ] {
            assert!(
                save_doc(tmp.path(), bad, "content").is_err(),
                "expected `{bad}` to be rejected"
            );
        }

        let oversized = "a".repeat(KNOWLEDGE_MAX_BYTES + 1);
        let err = save_doc(tmp.path(), "huge", &oversized).unwrap_err();
        assert!(err.contains("limit"));
    }
}
