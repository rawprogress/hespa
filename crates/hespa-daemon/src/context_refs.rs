//! Inline `@`-Context References (`@file:path[:start-end]`, `@folder:path`,
//! `@diff`, `@staged`, `@git:N`) and live workspace path autocomplete.
//!
//! Security invariants:
//! - Every path is resolved against the session workspace/worktree root and
//!   verified via `fs::canonicalize` to stay strictly inside that root (zero traversal).
//! - Hard blocklist rejects `.ssh`, `.aws`, `.gnupg`, `.kube`, `.env`, `.env.*`,
//!   `.npmrc`, `.netrc`, `.zshrc`, `.bashrc` anywhere in the path.
//! - Binary files (null byte in first 8 KiB) are rejected.
//! - Strict resource caps: max 200 folder entries, max 10 git commits, 128 KiB total expansion.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use hespa_proto::ContextRefSuggestion;
use tokio::time::timeout;

/// Hard byte cap for total appended `@`-context expansion.
pub const MAX_EXPANSION_BYTES: usize = 128 * 1024;
const MAX_FOLDER_ENTRIES: usize = 200;
const MAX_GIT_COMMITS: usize = 10;
const MAX_COMPLETIONS: usize = 30;
const GIT_CMD_TIMEOUT: Duration = Duration::from_secs(10);

const BLOCKED_COMPONENTS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".env",
    ".npmrc",
    ".netrc",
    ".zshrc",
    ".bashrc",
    ".claude",
    ".codex",
    ".gemini",
    "id_rsa",
    "id_ed25519",
    "credentials.json",
    "auth.json",
    "oauth_creds.json",
    "auth.token",
];

const SKIP_WALK_DIRS: &[&str] = &[".git", "target", "node_modules", ".hespa-worktrees"];

/// Returns `true` if `path` matches any sensitive credential/config file or directory.
pub fn is_sensitive_path(path: &Path) -> bool {
    let mut prev: Option<String> = None;
    for comp in path.components() {
        let Component::Normal(os_name) = comp else {
            prev = None;
            continue;
        };
        let name = os_name.to_string_lossy().to_ascii_lowercase();
        if BLOCKED_COMPONENTS.contains(&name.as_str())
            || name.starts_with(".env.")
            || name.ends_with(".pem")
            || name.ends_with(".key")
            || name.starts_with("id_rsa.")
            || name.starts_with("id_ed25519.")
            || (prev.as_deref() == Some(".config") && name == "hespa")
        {
            return true;
        }
        prev = Some(name);
    }
    false
}

/// Expands inline `@`-context references in `message` relative to `workspace_root`.
///
/// If no valid `@`-references are present, returns `message` unchanged.
/// Otherwise appends a clean `\n\n--- Attached Context ---\n...` block capped at 128 KiB.
pub async fn expand_context_refs(message: &str, workspace_root: &Path) -> String {
    expand_context_refs_with_playbooks(message, workspace_root, None).await
}

/// Expands inline `@`-context references including `@playbook:<name>[/<doc>]` when `playbooks_root` is provided.
pub async fn expand_context_refs_with_playbooks(
    message: &str,
    workspace_root: &Path,
    playbooks_root: Option<&Path>,
) -> String {
    let tokens = extract_ref_tokens(message);
    if tokens.is_empty() {
        return message.to_owned();
    }

    let mut sections: Vec<String> = Vec::new();
    let mut used_bytes: usize = 0;

    for token in tokens {
        if used_bytes >= MAX_EXPANSION_BYTES {
            break;
        }
        let remaining = MAX_EXPANSION_BYTES.saturating_sub(used_bytes);
        let section = if token == "@diff" {
            expand_git_diff(workspace_root, false).await
        } else if token == "@staged" {
            expand_git_diff(workspace_root, true).await
        } else if let Some(rest) = token.strip_prefix("@git:") {
            let count = rest.parse::<usize>().unwrap_or(5).clamp(1, MAX_GIT_COMMITS);
            expand_git_log(workspace_root, count).await
        } else if let Some(spec) = token.strip_prefix("@file:") {
            expand_file_ref(workspace_root, spec)
        } else if let Some(spec) = token.strip_prefix("@folder:") {
            expand_folder_ref(workspace_root, spec)
        } else if let Some(spec) = token.strip_prefix("@playbook:") {
            playbooks_root.and_then(|pb_root| expand_playbook_ref(pb_root, spec))
        } else {
            None
        };

        if let Some(body) = section {
            let bounded = truncate_bytes(&body, remaining);
            used_bytes = used_bytes.saturating_add(bounded.len() + 2);
            sections.push(bounded);
        }
    }

    if sections.is_empty() {
        return message.to_owned();
    }

    let mut out = String::with_capacity(message.len() + used_bytes + 32);
    out.push_str(message);
    out.push_str("\n\n--- Attached Context ---\n");
    out.push_str(&sections.join("\n\n"));
    out
}

/// Computes live autocomplete suggestions for an inline `@`-context reference prefix.
pub fn complete_context_ref(workspace_root: &Path, raw_prefix: &str) -> Vec<ContextRefSuggestion> {
    complete_context_ref_with_playbooks(workspace_root, raw_prefix, None)
}

/// Computes live autocomplete suggestions including `@playbook:<name>[/<guide>]` when `playbooks_root` is provided.
pub fn complete_context_ref_with_playbooks(
    workspace_root: &Path,
    raw_prefix: &str,
    playbooks_root: Option<&Path>,
) -> Vec<ContextRefSuggestion> {
    let trimmed = raw_prefix.trim();
    let normalized = if trimmed.starts_with('@') {
        trimmed.to_owned()
    } else {
        format!("@{trimmed}")
    };
    let lower = normalized.to_ascii_lowercase();

    let mut out: Vec<ContextRefSuggestion> = Vec::new();

    // Built-in static context references.
    let builtins = [
        ("@diff", "Uncommitted git diff (HEAD)", "git"),
        ("@staged", "Staged git diff (--cached)", "git"),
        ("@git:5", "Last 5 git commits", "git"),
        (
            "@file:",
            "Attach workspace file (@file:path[:start-end])",
            "file",
        ),
        ("@folder:", "List workspace folder (@folder:path)", "folder"),
        (
            "@playbook:",
            "Attach Playbook handbook or guide (@playbook:name[/guide])",
            "playbook",
        ),
    ];
    for (tok, label, kind) in builtins {
        if lower == "@" || tok.starts_with(&lower) {
            out.push(ContextRefSuggestion {
                token: tok.to_owned(),
                label: label.to_owned(),
                kind: kind.to_owned(),
            });
        }
    }

    // Dynamic `@playbook:` completions
    if let Some(pb_root) = playbooks_root
        && (lower == "@" || lower.starts_with("@playbook:") || "@playbook:".starts_with(&lower))
    {
        let pb_needle = normalized
            .strip_prefix("@playbook:")
            .unwrap_or("")
            .to_ascii_lowercase();
        if let Ok(pbs) = crate::playbooks::list_playbooks(pb_root) {
            for pb in pbs {
                if out.len() >= MAX_COMPLETIONS {
                    break;
                }
                let base_tok = format!("@playbook:{}", pb.slug);
                if pb_needle.is_empty() || pb.slug.contains(&pb_needle) {
                    out.push(ContextRefSuggestion {
                        token: base_tok.clone(),
                        label: format!(
                            "{} ({} obs, {} guides)",
                            pb.slug, pb.observation_count, pb.guide_count
                        ),
                        kind: "playbook".to_owned(),
                    });
                }
                if pb_needle.starts_with(&format!("{}/", pb.slug)) || pb_needle == pb.slug {
                    let sub_needle = pb_needle
                        .strip_prefix(&format!("{}/", pb.slug))
                        .unwrap_or("");
                    for g in crate::playbooks::store::list_guides(&pb_root.join(&pb.slug)) {
                        if out.len() >= MAX_COMPLETIONS {
                            break;
                        }
                        if sub_needle.is_empty() || g.slug.contains(sub_needle) {
                            out.push(ContextRefSuggestion {
                                token: format!("@playbook:{}/{}", pb.slug, g.slug),
                                label: format!("{} · {}", pb.slug, g.title),
                                kind: "playbook".to_owned(),
                            });
                        }
                    }
                }
            }
        }
        if lower.starts_with("@playbook:") {
            return out;
        }
    }

    // Dynamic workspace file / folder completions.
    let (mode_folder, needle) = if let Some(rest) = normalized.strip_prefix("@folder:") {
        (true, rest.to_ascii_lowercase())
    } else if let Some(rest) = normalized.strip_prefix("@file:") {
        (false, rest.to_ascii_lowercase())
    } else if let Some(rest) = normalized.strip_prefix('@') {
        (false, rest.to_ascii_lowercase())
    } else {
        (false, String::new())
    };

    if let Ok(canon_root) = fs::canonicalize(workspace_root) {
        let mut collected: Vec<(String, bool)> = Vec::new();
        walk_workspace_entries(&canon_root, &canon_root, 0, &mut collected);
        collected.sort_by(|a, b| a.0.cmp(&b.0));

        for (rel, is_dir) in collected {
            if out.len() >= MAX_COMPLETIONS {
                break;
            }
            if mode_folder && !is_dir {
                continue;
            }
            if !mode_folder && normalized.starts_with("@file:") && is_dir {
                continue;
            }
            let rel_lower = rel.to_ascii_lowercase();
            if !needle.is_empty() && !rel_lower.contains(&needle) {
                continue;
            }
            let (token, kind) = if is_dir {
                (format!("@folder:{rel}"), "folder")
            } else {
                (format!("@file:{rel}"), "file")
            };
            out.push(ContextRefSuggestion {
                label: rel,
                token,
                kind: kind.to_owned(),
            });
        }
    }

    out.truncate(MAX_COMPLETIONS);
    out
}

fn extract_ref_tokens(message: &str) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut tokens = Vec::new();

    for raw in message.split_whitespace() {
        let cleaned =
            raw.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '[' | ']' | '"' | '\''));
        let cleaned = cleaned.trim_end_matches('.');
        let is_ref = cleaned == "@diff"
            || cleaned == "@staged"
            || cleaned.starts_with("@git:")
            || cleaned.starts_with("@file:")
            || cleaned.starts_with("@folder:")
            || cleaned.starts_with("@playbook:");
        if is_ref && seen.insert(cleaned.to_owned()) {
            tokens.push(cleaned.to_owned());
        }
    }
    tokens
}

fn expand_playbook_ref(playbooks_root: &Path, spec: &str) -> Option<String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (pb_name, sub) = match trimmed.split_once('/') {
        Some((p, s)) => (p.trim(), Some(s.trim())),
        None => (trimmed, None),
    };
    let slug = crate::playbooks::sanitize_playbook_slug(pb_name).ok()?;
    let rel_path = match sub {
        None | Some("") => "PLAYBOOK.md".to_owned(),
        Some(s) if s.starts_with("guides/") || s.starts_with("observations/") => {
            if s.ends_with(".md") {
                s.to_owned()
            } else {
                format!("{s}.md")
            }
        }
        Some(s) => {
            let guide_candidate = if s.ends_with(".md") {
                format!("guides/{s}")
            } else {
                format!("guides/{s}.md")
            };
            if playbooks_root.join(&slug).join(&guide_candidate).is_file() {
                guide_candidate
            } else if s.ends_with(".md") {
                format!("observations/{s}")
            } else {
                format!("observations/{s}.md")
            }
        }
    };
    let content = crate::playbooks::read_playbook_doc(playbooks_root, &slug, &rel_path).ok()?;
    Some(format!(
        "### @playbook:{slug}/{rel_path}\n\n{}",
        content.trim()
    ))
}

pub(crate) fn resolve_contained_path(
    workspace_root: &Path,
    raw_rel: &str,
) -> Result<PathBuf, String> {
    let cleaned = raw_rel.trim();
    if cleaned.is_empty() {
        return Err("empty path".to_owned());
    }
    let raw_path = Path::new(cleaned);
    if is_sensitive_path(raw_path) {
        return Err(format!("refused sensitive path `{cleaned}`"));
    }

    let canon_root = fs::canonicalize(workspace_root)
        .map_err(|err| format!("workspace root unavailable: {err}"))?;
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        canon_root.join(raw_path)
    };

    let canon_target =
        fs::canonicalize(&candidate).map_err(|err| format!("path `{cleaned}` not found: {err}"))?;

    if !canon_target.starts_with(&canon_root) {
        return Err(format!(
            "refused path `{cleaned}` outside workspace boundary"
        ));
    }
    if is_sensitive_path(&canon_target) {
        return Err(format!("refused sensitive path `{cleaned}`"));
    }
    Ok(canon_target)
}

fn split_file_and_line_range(spec: &str) -> (&str, Option<(usize, usize)>) {
    if let Some((path_part, range_part)) = spec.rsplit_once(':')
        && !path_part.is_empty()
    {
        if let Some((start_s, end_s)) = range_part.split_once('-') {
            if let (Ok(start), Ok(end)) = (start_s.parse::<usize>(), end_s.parse::<usize>())
                && start >= 1
                && end >= start
            {
                return (path_part, Some((start, end)));
            }
        } else if let Ok(single) = range_part.parse::<usize>()
            && single >= 1
        {
            return (path_part, Some((single, single)));
        }
    }
    (spec, None)
}

fn expand_file_ref(workspace_root: &Path, spec: &str) -> Option<String> {
    let (path_str, range) = split_file_and_line_range(spec);
    let target = match resolve_contained_path(workspace_root, path_str) {
        Ok(p) => p,
        Err(reason) => return Some(format!("### @file:{spec}\n[skipped: {reason}]")),
    };
    if !target.is_file() {
        return Some(format!("### @file:{spec}\n[skipped: not a regular file]"));
    }

    let bytes = match fs::read(&target) {
        Ok(b) => b,
        Err(err) => return Some(format!("### @file:{spec}\n[skipped: {err}]")),
    };

    // Binary rejection: check first 8 KiB for null bytes.
    let probe_len = bytes.len().min(8192);
    if bytes[..probe_len].contains(&0) {
        return Some(format!("### @file:{spec}\n[skipped: binary file rejected]"));
    }

    let text = String::from_utf8_lossy(&bytes);
    let body = if let Some((start, end)) = range {
        let lines: Vec<&str> = text.lines().collect();
        let start_idx = start.saturating_sub(1).min(lines.len());
        let end_idx = end.min(lines.len());
        lines[start_idx..end_idx]
            .iter()
            .enumerate()
            .map(|(offset, line)| format!("{:>4} | {line}", start_idx + offset + 1))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text.into_owned()
    };

    Some(format!("### @file:{spec}\n```\n{body}\n```"))
}

fn expand_folder_ref(workspace_root: &Path, spec: &str) -> Option<String> {
    let target = match resolve_contained_path(workspace_root, spec) {
        Ok(p) => p,
        Err(reason) => return Some(format!("### @folder:{spec}\n[skipped: {reason}]")),
    };
    if !target.is_dir() {
        return Some(format!("### @folder:{spec}\n[skipped: not a directory]"));
    }

    let mut entries: Vec<String> = Vec::new();
    let Ok(read_dir) = fs::read_dir(&target) else {
        return Some(format!(
            "### @folder:{spec}\n[skipped: unreadable directory]"
        ));
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if is_sensitive_path(&path) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let suffix = if path.is_dir() { "/" } else { "" };
        entries.push(format!("{name}{suffix}"));
    }
    entries.sort();
    let total = entries.len();
    entries.truncate(MAX_FOLDER_ENTRIES);

    let mut listing = entries
        .into_iter()
        .map(|e| format!("- {e}"))
        .collect::<Vec<_>>()
        .join("\n");
    if total > MAX_FOLDER_ENTRIES {
        listing.push_str(&format!(
            "\n… ({} more entries truncated)",
            total - MAX_FOLDER_ENTRIES
        ));
    }

    Some(format!("### @folder:{spec}\n{listing}"))
}

async fn expand_git_diff(workspace_root: &Path, staged: bool) -> Option<String> {
    let header = if staged { "### @staged" } else { "### @diff" };
    let args: &[&str] = if staged {
        &["diff", "--cached"]
    } else {
        &["diff", "HEAD"]
    };
    let output = match run_git(workspace_root, args).await {
        Ok(out) if out.status.success() => out,
        _ if !staged => match run_git(workspace_root, &["diff"]).await {
            Ok(out) if out.status.success() => out,
            _ => return Some(format!("{header}\n[unavailable: not a git repository]")),
        },
        _ => return Some(format!("{header}\n[unavailable: not a git repository]")),
    };
    let diff = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if diff.is_empty() {
        Some(format!("{header}\n(no changes)"))
    } else {
        Some(format!("{header}\n```diff\n{diff}\n```"))
    }
}

async fn expand_git_log(workspace_root: &Path, count: usize) -> Option<String> {
    let n_str = count.to_string();
    let header = format!("### @git:{count}");
    let Ok(out) = run_git(
        workspace_root,
        &["log", "-n", &n_str, "--stat", "--oneline"],
    )
    .await
    else {
        return Some(format!("{header}\n[unavailable: not a git repository]"));
    };
    if !out.status.success() {
        return Some(format!("{header}\n[unavailable: git log failed]"));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if text.is_empty() {
        Some(format!("{header}\n(no commits)"))
    } else {
        Some(format!("{header}\n```\n{text}\n```"))
    }
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = crate::git_cmd::hardened_git(dir);
    cmd.args(crate::git_cmd::harden_diff_args(args));
    timeout(GIT_CMD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "git timed out".to_owned())?
        .map_err(|err| err.to_string())
}

fn walk_workspace_entries(
    root: &Path,
    current: &Path,
    depth: usize,
    out: &mut Vec<(String, bool)>,
) {
    if depth > 4 || out.len() >= 250 {
        return;
    }
    let Ok(rd) = fs::read_dir(current) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= 250 {
            break;
        }
        let path = entry.path();
        if is_sensitive_path(&path) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if SKIP_WALK_DIRS.contains(&name.as_str()) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let is_dir = path.is_dir();
        out.push((rel_str, is_dir));
        if is_dir {
            walk_workspace_entries(root, &path, depth + 1, out);
        }
    }
}

fn truncate_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    out.push_str("\n… [context truncated at 128 KiB cap]");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn expands_file_range_folder_and_enforces_security_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let outside = tmp.path().join("secret.txt");
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(&outside, "TOP SECRET").unwrap();
        fs::write(ws.join("src/main.rs"), "line1\nline2\nline3\nline4\n").unwrap();
        fs::write(ws.join(".env"), "API_KEY=supersecret").unwrap();
        fs::write(ws.join(".env.production"), "DB_PASS=nope").unwrap();
        fs::write(ws.join("binary.bin"), b"abc\0def").unwrap();

        // Valid @file with line range + @folder
        let expanded =
            expand_context_refs("Review @file:src/main.rs:2-3 and @folder:src", &ws).await;
        assert!(expanded.contains("--- Attached Context ---"));
        assert!(expanded.contains("2 | line2"));
        assert!(expanded.contains("3 | line3"));
        assert!(!expanded.contains("1 | line1"));
        assert!(expanded.contains("- main.rs"));

        // Path traversal, .env, .env.*, and binary files MUST be rejected.
        let blocked = expand_context_refs(
            "Leak @file:../secret.txt @file:.env @file:.env.production @file:binary.bin",
            &ws,
        )
        .await;
        assert!(!blocked.contains("TOP SECRET"));
        assert!(!blocked.contains("supersecret"));
        assert!(!blocked.contains("DB_PASS"));
        assert!(blocked.contains("outside workspace boundary"));
        assert!(blocked.contains("refused sensitive path"));
        assert!(blocked.contains("binary file rejected"));

        // Completions list safe files and never leak .env.
        let items = complete_context_ref(&ws, "@file:");
        assert!(items.iter().any(|i| i.token == "@file:src/main.rs"));
        assert!(!items.iter().any(|i| i.token.contains(".env")));
    }

    #[tokio::test]
    async fn respects_128kib_expansion_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let big = "a".repeat(200 * 1024);
        fs::write(tmp.path().join("huge.txt"), &big).unwrap();

        let expanded = expand_context_refs("Inspect @file:huge.txt", tmp.path()).await;
        assert!(expanded.len() <= MAX_EXPANSION_BYTES + 256);
        assert!(expanded.contains("truncated"));
    }

    #[tokio::test]
    async fn expands_and_completes_playbook_context_refs() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let pb_root = tmp.path().join("playbooks");
        fs::create_dir_all(&ws).unwrap();
        let (_, pb_dir) = crate::playbooks::ensure_playbook_dirs(&pb_root, "rust").unwrap();
        fs::write(
            pb_dir.join("PLAYBOOK.md"),
            "# Playbook: rust\nAlways use bounded queues.\n",
        )
        .unwrap();
        fs::write(
            pb_dir.join("guides/async-locks.md"),
            "# Guide: async-locks\nDrop MutexGuard before await.\n",
        )
        .unwrap();

        let expanded = expand_context_refs_with_playbooks(
            "Check @playbook:rust and @playbook:rust/async-locks",
            &ws,
            Some(&pb_root),
        )
        .await;
        assert!(expanded.contains("Always use bounded queues."));
        assert!(expanded.contains("Drop MutexGuard before await."));

        let comps = complete_context_ref_with_playbooks(&ws, "@playbook:rust/", Some(&pb_root));
        assert!(
            comps
                .iter()
                .any(|c| c.token == "@playbook:rust/async-locks")
        );
    }

    #[test]
    fn sensitive_path_blocks_engine_configs_keys_and_hespa_config() {
        for blocked in [
            ".claude/credentials.json",
            ".codex/auth.json",
            ".gemini/oauth_creds.json",
            "/home/user/.config/hespa/config.toml",
            "certs/server.pem",
            "tls/private.key",
            "keys/id_rsa",
            "keys/id_ed25519",
            "nested/credentials.json",
            "nested/auth.json",
            "nested/oauth_creds.json",
            "data/auth.token",
        ] {
            assert!(
                is_sensitive_path(Path::new(blocked)),
                "expected `{blocked}` to be blocked as sensitive"
            );
        }
        assert!(!is_sensitive_path(Path::new("src/main.rs")));
        assert!(!is_sensitive_path(Path::new("docs/config/hespa.md")));
    }
}
