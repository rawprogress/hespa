//! Curated shared knowledge manager backed by plain Markdown files under
//! `<data_dir>/shared/KNOWLEDGE/*.md`.
//!
//! Design invariants:
//! - Human-readable, inspectable Markdown files (zero vector-DB hallucination).
//! - Strict slug validation preventing path traversal.
//! - Hard 32 KB cap per document to keep knowledge concise and bounded.
//! - An optional external vault (`[knowledge] vault_path`, e.g. an Obsidian vault) is
//!   searched and read recursively but never written. Hidden entries (`.obsidian`,
//!   `.git`, `.trash`) and symlinks are skipped, and reads must resolve inside the vault.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use hespa_proto::{KNOWLEDGE_VAULT_PREFIX, KnowledgeDoc, KnowledgeHit, KnowledgeSource};

/// Hard maximum size in bytes per curated knowledge document.
pub const KNOWLEDGE_MAX_BYTES: usize = 32 * 1024;

const MAX_HITS_PER_DOC: usize = 3;
const MAX_TOTAL_HITS: usize = 25;
const MAX_SNIPPET_CHARS: usize = 240;

/// Returns `<data_dir>/shared/KNOWLEDGE`.
pub fn knowledge_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("shared").join("KNOWLEDGE")
}

/// Validates and sanitizes a knowledge document name into a safe single-component slug
/// (see [`hespa_proto::knowledge_doc_slug`]).
pub fn sanitize_doc_name(raw_name: &str) -> Result<String, String> {
    hespa_proto::knowledge_doc_slug(raw_name)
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
        // A hand-placed file that is unreadable or not UTF-8 must not break the list (and
        // search) of every other document.
        let content = match fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "skipping unreadable knowledge document");
                continue;
            }
        };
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
            source: KnowledgeSource::Shared,
            truncated: false,
        });
    }

    docs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(docs)
}

/// Creates a knowledge document under `<data_dir>/shared/KNOWLEDGE/<slug>.md`. An
/// existing document is only replaced with `overwrite`.
pub fn save_doc(
    data_dir: &Path,
    name: &str,
    content: &str,
    overwrite: bool,
) -> Result<KnowledgeDoc, String> {
    if name.trim().starts_with(KNOWLEDGE_VAULT_PREFIX) {
        return Err(
            "vault notes are read-only; Hespa never writes to the knowledge vault".to_owned(),
        );
    }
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

    if !overwrite && path.exists() {
        return Err(format!(
            "knowledge document `{slug}` already exists; save it with overwrite to replace it"
        ));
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
        source: KnowledgeSource::Shared,
        truncated: false,
    })
}

/// Deletes a shared knowledge document; returns its slug. Vault notes are never touched.
pub fn delete_doc(data_dir: &Path, name: &str) -> Result<String, String> {
    if name.trim().starts_with(KNOWLEDGE_VAULT_PREFIX) {
        return Err(
            "vault notes are read-only; Hespa never deletes from the knowledge vault".to_owned(),
        );
    }
    let slug = sanitize_doc_name(name)?;
    let dir = knowledge_dir(data_dir);
    let path = dir.join(format!("{slug}.md"));
    if path.parent() != Some(dir.as_path()) {
        return Err("refusing to delete outside knowledge directory".to_owned());
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(slug),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            Err(format!("no knowledge document `{slug}`"))
        }
        Err(err) => Err(format!(
            "failed deleting knowledge document `{slug}`: {err}"
        )),
    }
}

/// Fast case-insensitive line-context search across all curated knowledge documents.
pub fn search_docs(data_dir: &Path, query: &str) -> io::Result<Vec<KnowledgeHit>> {
    search_all(data_dir, None, query)
}

/// Searches the curated documents and, when configured, the external vault.
/// Curated hits rank before vault hits of the same quality.
pub fn search_all(
    data_dir: &Path,
    vault: Option<&Path>,
    query: &str,
) -> io::Result<Vec<KnowledgeHit>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut docs: Vec<(String, KnowledgeSource, String)> = list_docs(data_dir)?
        .into_iter()
        .map(|d| (d.name, KnowledgeSource::Shared, d.content))
        .collect();
    if let Some(root) = vault {
        for file in vault_files(root) {
            if file.size > VAULT_SEARCH_MAX_FILE_BYTES {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&file.abs) {
                docs.push((vault_name(&file.rel), KnowledgeSource::Vault, content));
            }
        }
    }
    Ok(score_hits(docs, trimmed))
}

fn score_hits(docs: Vec<(String, KnowledgeSource, String)>, query: &str) -> Vec<KnowledgeHit> {
    let query_lower = query.to_lowercase();
    let terms: Vec<&str> = query_lower.split_whitespace().collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u8, KnowledgeHit)> = Vec::new();

    for (name, source, content) in docs {
        let lines: Vec<&str> = content.lines().collect();
        let name_lower = name.to_lowercase();
        let mut doc_hits = 0usize;
        let mut last_matched_idx: Option<usize> = None;
        let rank = |p: u8| if source.is_shared() { p } else { p + 3 };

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
                rank(priority),
                KnowledgeHit {
                    name: name.clone(),
                    snippet,
                    source,
                },
            ));
            doc_hits += 1;
        }

        // Fallback: match document title or multi-line window if no single line matched.
        if doc_hits == 0 {
            let full_lower = content.to_lowercase();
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
                    format!("# {name}")
                } else {
                    build_line_context(&lines, first_hit_line)
                };
                scored.push((
                    rank(2),
                    KnowledgeHit {
                        name,
                        snippet,
                        source,
                    },
                ));
            }
        }
    }

    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored
        .into_iter()
        .take(MAX_TOTAL_HITS)
        .map(|(_, hit)| hit)
        .collect()
}

// ============================================================================
// External read-only vault (`[knowledge] vault_path`)
// ============================================================================

/// Most vault files indexed (listing and search).
const VAULT_MAX_FILES: usize = 10_000;
/// Deepest folder level walked below the vault root.
const VAULT_MAX_DEPTH: usize = 24;
/// Larger notes are skipped by search (reading them is still allowed up to the read cap).
const VAULT_SEARCH_MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Largest note returned by [`read_doc`].
const VAULT_READ_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// One Markdown file in the vault.
#[derive(Debug, Clone)]
struct VaultFile {
    /// Path relative to the vault root with `/` separators.
    rel: String,
    abs: PathBuf,
    size: u64,
    modified: Option<DateTime<Utc>>,
}

fn vault_name(rel: &str) -> String {
    format!("{KNOWLEDGE_VAULT_PREFIX}{rel}")
}

fn is_note(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
}

/// Walks the vault (no symlinks, no hidden entries), sorted by relative path.
fn vault_files(root: &Path) -> Vec<VaultFile> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if out.len() >= VAULT_MAX_FILES {
                break;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            // `DirEntry::file_type` does not follow symlinks: links are skipped.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if depth < VAULT_MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if kind.is_file() && is_note(&path) {
                let Ok(rel) = path.strip_prefix(root) else {
                    continue;
                };
                let rel = rel
                    .components()
                    .filter_map(|c| c.as_os_str().to_str())
                    .collect::<Vec<_>>()
                    .join("/");
                let meta = entry.metadata().ok();
                out.push(VaultFile {
                    rel,
                    abs: path,
                    size: meta.as_ref().map_or(0, std::fs::Metadata::len),
                    modified: meta
                        .and_then(|m| m.modified().ok())
                        .map(DateTime::<Utc>::from),
                });
            }
        }
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

/// Vault notes as list entries without content (`truncated`; read with [`read_doc`]).
pub fn list_vault_docs(root: &Path) -> Vec<KnowledgeDoc> {
    vault_files(root)
        .into_iter()
        .map(|f| KnowledgeDoc {
            name: vault_name(&f.rel),
            content: String::new(),
            updated_at: f.modified.unwrap_or_else(Utc::now),
            source: KnowledgeSource::Vault,
            truncated: true,
        })
        .collect()
}

/// Reads one document: a curated `shared/KNOWLEDGE` doc by name, or `vault:<path>` from
/// the vault. Vault paths must stay inside the vault (after resolving symlinks) and name
/// a Markdown file.
pub fn read_doc(data_dir: &Path, vault: Option<&Path>, name: &str) -> Result<KnowledgeDoc, String> {
    let name = name.trim();
    if let Some(rel) = name.strip_prefix(KNOWLEDGE_VAULT_PREFIX) {
        let root = vault.ok_or("no knowledge vault is configured (`[knowledge] vault_path`)")?;
        return read_vault_doc(root, rel);
    }
    // Hand-placed files are listed under their own stem (`Team Notes`), which the slug
    // (`team-notes`) does not match: read the exact file first.
    let (slug, path) = match exact_doc_path(data_dir, name) {
        Some(path) => (name.to_owned(), path),
        None => {
            let slug = sanitize_doc_name(name)?;
            let path = knowledge_dir(data_dir).join(format!("{slug}.md"));
            (slug, path)
        }
    };
    let content = fs::read(&path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|_| format!("knowledge document `{slug}` not found"))?;
    let updated_at = fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(Utc::now);
    Ok(KnowledgeDoc {
        name: slug,
        content,
        updated_at,
        source: KnowledgeSource::Shared,
        truncated: false,
    })
}

/// `shared/KNOWLEDGE/<name>.md` when `name` is a plain file stem (no path separators, no
/// leading dot) of an existing document.
fn exact_doc_path(data_dir: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', '\0'])
        || name.contains("..")
    {
        return None;
    }
    // Compare against the directory entries, so the match is exact on case-insensitive
    // file systems too.
    let dir = knowledge_dir(data_dir);
    let wanted = format!("{name}.md");
    fs::read_dir(&dir)
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_str() == Some(wanted.as_str()))
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
}

fn read_vault_doc(root: &Path, rel: &str) -> Result<KnowledgeDoc, String> {
    let rel = rel.trim().trim_start_matches('/');
    let rel_path = Path::new(rel);
    let clean = !rel.is_empty()
        && !rel.contains('\0')
        && rel_path.components().all(|c| match c {
            Component::Normal(part) => part.to_str().is_some_and(|p| !p.starts_with('.')),
            _ => false,
        });
    if !clean || !is_note(rel_path) {
        return Err(format!("invalid vault note path `{rel}`"));
    }
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("knowledge vault `{}` is not readable: {e}", root.display()))?;
    let target = root_canon
        .join(rel_path)
        .canonicalize()
        .map_err(|_| format!("vault note `{rel}` not found"))?;
    if !target.starts_with(&root_canon) {
        return Err(format!("vault note `{rel}` resolves outside the vault"));
    }
    let meta = fs::metadata(&target).map_err(|e| format!("vault note `{rel}`: {e}"))?;
    if !meta.is_file() {
        return Err(format!("vault note `{rel}` is not a file"));
    }
    if meta.len() > VAULT_READ_MAX_BYTES {
        return Err(format!(
            "vault note `{rel}` is too large ({} bytes > {VAULT_READ_MAX_BYTES})",
            meta.len()
        ));
    }
    let content = fs::read_to_string(&target)
        .map_err(|e| format!("failed reading vault note `{rel}`: {e}"))?;
    Ok(KnowledgeDoc {
        name: vault_name(rel),
        content,
        updated_at: meta
            .modified()
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(|_| Utc::now()),
        source: KnowledgeSource::Vault,
        truncated: false,
    })
}

/// Expands a configured vault path (`~` = home directory). `None` when unset or empty.
pub fn resolve_vault_path(raw: Option<&str>) -> Option<PathBuf> {
    let raw = raw.map(str::trim).filter(|s| !s.is_empty())?;
    if raw == "~" {
        return directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return directories::BaseDirs::new().map(|d| d.home_dir().join(rest));
    }
    Some(PathBuf::from(raw))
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

    /// Found by the knowledge-name property test: the `.md` suffix check sliced the last
    /// three bytes and panicked inside a multi-byte character.
    #[test]
    fn doc_names_ending_in_multibyte_characters_do_not_panic() {
        assert!(sanitize_doc_name("😀").is_err());
        assert!(sanitize_doc_name("a😀").is_err());
        assert_eq!(sanitize_doc_name("Notes.MD").unwrap(), "notes");
        assert_eq!(sanitize_doc_name("é.md").map_err(|_| ()), Err(()));
    }

    /// Found by the feature audit: one non-UTF-8 file broke `list` and `search` of every
    /// document, and hand-placed files were listed under a name `read_doc` could not open.
    #[test]
    fn hand_placed_docs_are_readable_and_bad_files_do_not_break_the_list() {
        let tmp = tempfile::tempdir().unwrap();
        save_doc(tmp.path(), "runbook", "restart the cache\n", false).unwrap();
        let dir = knowledge_dir(tmp.path());
        std::fs::write(dir.join("Team Notes.md"), "gamma ray\n").unwrap();
        std::fs::write(dir.join("binary.md"), [0xff_u8, 0xfe, b'x']).unwrap();

        let names: Vec<String> = list_docs(tmp.path())
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["Team Notes", "binary", "runbook"]);
        assert_eq!(search_docs(tmp.path(), "gamma").unwrap().len(), 1);

        let doc = read_doc(tmp.path(), None, "Team Notes").unwrap();
        assert_eq!(doc.name, "Team Notes");
        assert_eq!(doc.content, "gamma ray\n");
        // Slugged names still resolve, and path tricks never escape the directory.
        assert_eq!(
            read_doc(tmp.path(), None, "Runbook").unwrap().name,
            "runbook"
        );
        assert!(read_doc(tmp.path(), None, "../Team Notes").is_err());
        assert!(read_doc(tmp.path(), None, ".hidden").is_err());
    }

    #[test]
    fn saving_over_a_doc_needs_overwrite_and_docs_can_be_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        save_doc(tmp.path(), "Runbook", "v1", false).unwrap();
        let err = save_doc(tmp.path(), "runbook.md", "v2", false).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(read_doc(tmp.path(), None, "runbook").unwrap().content, "v1");
        save_doc(tmp.path(), "runbook", "v2", true).unwrap();
        assert_eq!(read_doc(tmp.path(), None, "runbook").unwrap().content, "v2");

        assert_eq!(delete_doc(tmp.path(), "Runbook.md").unwrap(), "runbook");
        assert!(list_docs(tmp.path()).unwrap().is_empty());
        assert!(
            delete_doc(tmp.path(), "runbook")
                .unwrap_err()
                .contains("no knowledge")
        );
        assert!(delete_doc(tmp.path(), "../etc").is_err());
        assert!(delete_doc(tmp.path(), "vault:Projects/Plan.md").is_err());
    }

    #[test]
    fn save_list_and_search_knowledge_docs() {
        let tmp = tempfile::tempdir().unwrap();

        assert!(list_docs(tmp.path()).unwrap().is_empty());

        let doc = save_doc(
            tmp.path(),
            "Deploy Playbook.md",
            "# Production Deploys\nAlways run cargo clippy before tagging.\nTailscale MagicDNS host: studio.ts.net\n",
            false,
        )
        .unwrap();
        assert_eq!(doc.name, "deploy-playbook");

        save_doc(
            tmp.path(),
            "architecture",
            "# Architecture\nSingle-owner SQLite with WAL and FULLFSYNC.\n",
            false,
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
                save_doc(tmp.path(), bad, "content", false).is_err(),
                "expected `{bad}` to be rejected"
            );
        }

        let oversized = "a".repeat(KNOWLEDGE_MAX_BYTES + 1);
        let err = save_doc(tmp.path(), "huge", &oversized, false).unwrap_err();
        assert!(err.contains("limit"));
    }

    #[test]
    fn vault_is_listed_searched_and_read_but_never_escaped_or_written() {
        let data = tempfile::tempdir().unwrap();
        let vault = tempfile::tempdir().unwrap();
        let root = vault.path();
        fs::create_dir_all(root.join("Projects/Deep")).unwrap();
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(
            root.join("Projects/Plan.md"),
            "# Plan\nShip the quarterly backup audit.\n",
        )
        .unwrap();
        fs::write(root.join("Projects/Deep/Notes.markdown"), "nothing here").unwrap();
        fs::write(root.join(".obsidian/workspace.md"), "backup audit hidden").unwrap();
        fs::write(root.join("image.png"), "backup audit binary").unwrap();
        let outside = data.path().join("secret.md");
        fs::write(&outside, "backup audit secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("Projects/link.md")).unwrap();

        save_doc(data.path(), "runbook", "Backup audit runs monthly.", false).unwrap();

        let listed: Vec<String> = list_vault_docs(root).into_iter().map(|d| d.name).collect();
        assert_eq!(
            listed,
            vec![
                "vault:Projects/Deep/Notes.markdown",
                "vault:Projects/Plan.md"
            ]
        );

        let hits = search_all(data.path(), Some(root), "backup audit").unwrap();
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, vec!["runbook", "vault:Projects/Plan.md"]);
        assert_eq!(hits[1].source, KnowledgeSource::Vault);

        let doc = read_doc(data.path(), Some(root), "vault:Projects/Plan.md").unwrap();
        assert!(doc.content.contains("quarterly"));
        assert_eq!(doc.source, KnowledgeSource::Vault);
        assert!(!doc.truncated);

        let shared = read_doc(data.path(), Some(root), "runbook").unwrap();
        assert_eq!(shared.source, KnowledgeSource::Shared);

        for bad in [
            "vault:../secret.md",
            "vault:/etc/passwd",
            "vault:.obsidian/workspace.md",
            "vault:image.png",
            "vault:Projects/link.md",
        ] {
            assert!(
                read_doc(data.path(), Some(root), bad).is_err(),
                "{bad} must fail"
            );
        }
        assert!(read_doc(data.path(), None, "vault:Projects/Plan.md").is_err());
        assert!(save_doc(data.path(), "vault:Projects/Plan.md", "overwrite", true).is_err());
        assert_eq!(
            fs::read_to_string(root.join("Projects/Plan.md")).unwrap(),
            "# Plan\nShip the quarterly backup audit.\n"
        );
    }
}
