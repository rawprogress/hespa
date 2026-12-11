//! Shared User Core (`shared/USER.md`) materialized into bot workspaces.
//!
//! Engines disagree on file imports: Claude Code skips `@/abs/path` imports outside the
//! workspace in non-interactive runs, Codex has no import syntax, and Antigravity only
//! expands `@[label](path)`. Persona files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`)
//! therefore carry a Hespa-managed block:
//!
//! ```text
//! <!-- hespa:user-core -->
//! ...
//! <!-- /hespa:user-core -->
//! ```
//!
//! - **Plain workspace** (not inside a git work tree, e.g. the default bot folder): the
//!   block holds the contents of `shared/USER.md` (at most `USER_CORE_MAX_BYTES`).
//! - **Git work tree**: the profile must never land in a file that can be committed. It
//!   is written to [`USER_CORE_FILE`] instead, which is excluded through the repository's
//!   local `.git/info/exclude` (never `.gitignore`), and the block only references it
//!   with the engine's in-project import (`@.hespa/user-core.md` for Claude Code and
//!   Gemini CLI, `@[USER.md](.hespa/user-core.md)` for Antigravity). Codex cannot import
//!   files: its bots get the profile in the harness note instead.
//!
//! The block is refreshed in place on every engine spawn, after an approved `USER.md`
//! proposal and once at daemon start. A legacy `@<data_dir>/shared/USER.md` line (written
//! by earlier Hespa versions) is replaced by the block; files without either are never
//! touched, so persona files the user wrote are left alone.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use hespa_proto::{Bot, EngineKind};

use super::{DbError, Store, USER_CORE_MAX_BYTES, persona_filename};

/// Opening marker of the managed User Core block.
pub const USER_CORE_START: &str = "<!-- hespa:user-core -->";
/// Closing marker of the managed User Core block.
pub const USER_CORE_END: &str = "<!-- /hespa:user-core -->";

/// Workspace-relative file holding the profile in git work trees (git-excluded).
pub const USER_CORE_FILE: &str = ".hespa/user-core.md";
/// `.git/info/exclude` pattern covering [`USER_CORE_FILE`] in every workspace of a repo.
const USER_CORE_EXCLUDE_PATTERN: &str = "**/.hespa/user-core.md";

/// Every engine-native persona filename a bot workspace may contain.
pub(crate) fn all_persona_filenames() -> [&'static str; 3] {
    [
        persona_filename(EngineKind::ClaudeCode),
        persona_filename(EngineKind::Codex),
        persona_filename(EngineKind::Gemini),
    ]
}

/// Largest prefix of `s` that fits in `max_bytes` without splitting a character.
fn truncate_to_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// `user_md` trimmed, budget-capped and with the block markers neutralized.
pub(crate) fn user_core_body(user_md: &str) -> String {
    let cleaned = user_md
        .replace(USER_CORE_START, "")
        .replace(USER_CORE_END, "");
    truncate_to_bytes(cleaned.trim(), USER_CORE_MAX_BYTES)
        .trim_end()
        .to_owned()
}

/// Wraps `body` in the block markers (bare markers when `body` is empty).
fn wrap_block(body: &str) -> String {
    if body.is_empty() {
        format!("{USER_CORE_START}\n{USER_CORE_END}")
    } else {
        format!("{USER_CORE_START}\n{body}\n{USER_CORE_END}")
    }
}

/// Renders the inline managed block for `user_md` (plain workspaces).
#[cfg(test)]
pub(crate) fn render_user_core_block(user_md: &str) -> String {
    wrap_block(&user_core_body(user_md))
}

/// The managed block for persona file `persona_file` in a git work tree: only an
/// in-project import of [`USER_CORE_FILE`], never the profile itself.
pub(crate) fn reference_user_core_block(persona_file: &str) -> String {
    if persona_file == persona_filename(EngineKind::Codex) {
        // AGENTS.md: Antigravity's import form (Codex ignores it and gets the profile in
        // the harness note).
        wrap_block(&format!("@[USER.md]({USER_CORE_FILE})"))
    } else {
        wrap_block(&format!("@{USER_CORE_FILE}"))
    }
}

/// `info/exclude` of the git repository whose work tree contains `workspace`, or `None`
/// when `workspace` is not inside a git work tree. Handles linked worktrees and
/// submodules (`.git` file with `gitdir:`; `commondir` for the shared git directory).
pub(crate) fn git_exclude_file(workspace: &Path) -> Option<PathBuf> {
    let dot_git = workspace
        .ancestors()
        .map(|dir| dir.join(".git"))
        .find(|p| p.exists())?;
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let raw = fs::read_to_string(&dot_git).ok()?;
        let target = raw.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
        let base = dot_git.parent()?;
        base.join(target)
    };
    let common = fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|c| git_dir.join(c.trim()))
        .unwrap_or(git_dir);
    Some(common.join("info").join("exclude"))
}

/// Appends [`USER_CORE_EXCLUDE_PATTERN`] to `exclude` unless it is already listed.
fn ensure_git_excluded(exclude: &Path) -> std::io::Result<()> {
    let existing = fs::read_to_string(exclude).unwrap_or_default();
    if existing
        .lines()
        .any(|l| l.trim() == USER_CORE_EXCLUDE_PATTERN)
    {
        return Ok(());
    }
    if let Some(dir) = exclude.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(exclude)?;
    let sep = if existing.is_empty() || existing.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    write!(
        file,
        "{sep}# Hespa: local copy of the shared user profile (never commit it)\n{USER_CORE_EXCLUDE_PATTERN}\n"
    )
}

/// Byte range of the managed block (markers included) in `text`.
pub(crate) fn block_span(text: &str) -> Option<(usize, usize)> {
    let start = text.find(USER_CORE_START)?;
    let rel_end = text[start..].find(USER_CORE_END)?;
    Some((start, start + rel_end + USER_CORE_END.len()))
}

/// Byte range of the legacy `@<user_md_path>` import line (without its newline).
pub(crate) fn legacy_line_span(text: &str, user_md_path: &Path) -> Option<(usize, usize)> {
    let legacy = format!("@{}", user_md_path.display());
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        if content.trim_end() == legacy {
            return Some((offset, offset + content.len()));
        }
        offset += line.len();
    }
    None
}

/// Returns `text` with its managed block (or legacy import line) replaced by `block`, or
/// `None` when `text` has neither. Unchanged surrounding bytes are preserved exactly.
pub(crate) fn replace_user_core(text: &str, user_md_path: &Path, block: &str) -> Option<String> {
    let (start, end) = block_span(text).or_else(|| legacy_line_span(text, user_md_path))?;
    let mut out = String::with_capacity(text.len() + block.len());
    out.push_str(&text[..start]);
    out.push_str(block);
    out.push_str(&text[end..]);
    Some(out)
}

/// Collapses the managed block (or the legacy import line) to bare markers so a
/// default-seeded persona file compares equal regardless of the current `USER.md`.
pub(crate) fn normalize_user_core(text: &str, user_md_path: &Path) -> String {
    let collapsed = format!("{USER_CORE_START}\n{USER_CORE_END}");
    replace_user_core(text, user_md_path, &collapsed).unwrap_or_else(|| text.to_owned())
}

impl Store {
    /// Refreshes the User Core block in every persona file of `bot`'s workspace (see the
    /// module docs). Returns the number of persona files written.
    pub fn sync_bot_user_core(&self, bot: &Bot) -> Result<usize, DbError> {
        self.sync_workspace_user_core(Path::new(&bot.workspace_path))
    }

    /// Refreshes the User Core block in every persona file of `workspace` that already
    /// has one (or the legacy import line). In a git work tree the profile goes to the
    /// git-excluded [`USER_CORE_FILE`] and the block only references it.
    pub fn sync_workspace_user_core(&self, workspace: &Path) -> Result<usize, DbError> {
        let user_md_path = self.shared_user_md_path();
        let mut managed = Vec::new();
        for name in all_persona_filenames() {
            let path = workspace.join(name);
            if !path.is_file() {
                continue;
            }
            let existing = fs::read_to_string(&path)?;
            if replace_user_core(&existing, &user_md_path, "").is_some() {
                managed.push((name, path, existing));
            }
        }
        if managed.is_empty() {
            return Ok(0);
        }
        let body = user_core_body(&fs::read_to_string(&user_md_path).unwrap_or_default());
        let git_exclude = git_exclude_file(workspace);
        if let Some(exclude) = &git_exclude {
            // Exclude first, then write: the file is never visible to `git add` unexcluded.
            ensure_git_excluded(exclude)?;
            let side = workspace.join(USER_CORE_FILE);
            let content = if body.is_empty() {
                String::new()
            } else {
                format!("{body}\n")
            };
            if fs::read_to_string(&side).ok().as_deref() != Some(content.as_str()) {
                if let Some(dir) = side.parent() {
                    fs::create_dir_all(dir)?;
                }
                fs::write(&side, content)?;
            }
        }
        let inline = wrap_block(&body);
        let mut written = 0;
        for (name, path, existing) in managed {
            let block = if git_exclude.is_some() {
                reference_user_core_block(name)
            } else {
                inline.clone()
            };
            if let Some(updated) = replace_user_core(&existing, &user_md_path, &block)
                && updated != existing
            {
                fs::write(&path, updated)?;
                written += 1;
            }
        }
        Ok(written)
    }

    /// The profile for the harness note of an engine that cannot import files (Codex,
    /// generic ACP agents) when `workspace` is a git work tree, where the persona file
    /// only references the git-excluded copy. `None` otherwise or when `USER.md` is empty.
    pub(crate) fn user_core_for_harness_note(
        &self,
        engine: EngineKind,
        workspace: &Path,
    ) -> Option<String> {
        if !matches!(engine, EngineKind::Codex | EngineKind::Acp) {
            return None;
        }
        git_exclude_file(workspace)?;
        let raw = fs::read_to_string(self.shared_user_md_path()).ok()?;
        Some(user_core_body(&raw)).filter(|b| !b.is_empty())
    }

    /// Refreshes the User Core block for every bot. Per-bot failures are returned as
    /// `(bot name, error)` so one unreadable workspace never blocks the others.
    pub fn sync_all_bots_user_core(&self) -> Result<Vec<(String, DbError)>, DbError> {
        let mut failures = Vec::new();
        for bot in self.list_bots()? {
            if let Err(err) = self.sync_bot_user_core(&bot) {
                failures.push((bot.name.clone(), err));
            }
        }
        Ok(failures)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn user_md() -> PathBuf {
        PathBuf::from("/data dir/shared/USER.md")
    }

    #[test]
    fn legacy_import_line_is_replaced_in_place_preserving_other_bytes() {
        let text = "# bot\n\nPersona.\n\n@/data dir/shared/USER.md\n\n## Mine\nkeep\n";
        let block = render_user_core_block("- likes tea\n");
        let out = replace_user_core(text, &user_md(), &block).unwrap();
        assert_eq!(
            out,
            "# bot\n\nPersona.\n\n<!-- hespa:user-core -->\n- likes tea\n<!-- /hespa:user-core -->\n\n## Mine\nkeep\n"
        );
        // A second refresh with new content only swaps the block.
        let block2 = render_user_core_block("- likes coffee");
        let out2 = replace_user_core(&out, &user_md(), &block2).unwrap();
        assert!(out2.contains("- likes coffee\n<!-- /hespa:user-core -->\n\n## Mine\nkeep\n"));
        assert!(!out2.contains("tea"));
    }

    #[test]
    fn files_without_block_or_exact_legacy_line_are_untouched() {
        let block = render_user_core_block("x");
        assert!(replace_user_core("# bot\nno import\n", &user_md(), &block).is_none());
        // Another path, or the line inside prose, is not the legacy import.
        assert!(replace_user_core("@/other/USER.md\n", &user_md(), &block).is_none());
        assert!(replace_user_core("see @/data dir/shared/USER.md\n", &user_md(), &block).is_none());
        // CRLF line endings keep their `\r\n`.
        let out = replace_user_core(
            "a\r\n@/data dir/shared/USER.md\r\nb\r\n",
            &user_md(),
            &block,
        )
        .unwrap();
        assert!(out.ends_with("<!-- /hespa:user-core -->\r\nb\r\n"));
    }

    #[test]
    fn block_respects_budget_and_neutralizes_markers() {
        let huge = "é".repeat(USER_CORE_MAX_BYTES);
        let block = render_user_core_block(&huge);
        let body = block
            .strip_prefix(&format!("{USER_CORE_START}\n"))
            .and_then(|b| b.strip_suffix(&format!("\n{USER_CORE_END}")))
            .unwrap();
        assert!(body.len() <= USER_CORE_MAX_BYTES);
        let tricky = render_user_core_block("a <!-- /hespa:user-core --> b");
        assert_eq!(tricky.matches(USER_CORE_END).count(), 1);
        assert_eq!(
            render_user_core_block("  \n"),
            format!("{USER_CORE_START}\n{USER_CORE_END}")
        );
    }

    #[test]
    fn normalize_treats_legacy_line_and_any_block_content_alike() {
        let legacy = "# b\n\n@/data dir/shared/USER.md\n";
        let fresh = format!("# b\n\n{}\n", render_user_core_block("anything"));
        assert_eq!(
            normalize_user_core(legacy, &user_md()),
            normalize_user_core(&fresh, &user_md())
        );
    }
}
