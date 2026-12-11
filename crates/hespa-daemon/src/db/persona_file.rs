//! The bot persona inside engine persona files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`).
//!
//! The persona is stored in the database (`bots.persona`) and written into the bot
//! workspace's persona files as a Hespa-managed region:
//!
//! ```text
//! # <bot name>
//!
//! <!-- hespa:persona -->
//! <persona>
//! <!-- /hespa:persona -->
//!
//! <!-- hespa:user-core -->
//! <!-- /hespa:user-core -->
//! ```
//!
//! Hespa appends more managed blocks to the same file over time (the User Core block, see
//! `user_core.rs`, and evolved context deltas `<!-- hespa:evo:<id> -->`, see
//! `evolution/agent_evo.rs`), and users may add their own text. A persona edit therefore
//! only replaces the content between the persona markers; everything else stays
//! byte-identical.
//!
//! Files written by earlier Hespa versions have no persona markers: there the persona is
//! the text between the `# <name>` heading and the first Hespa marker. It is migrated to
//! the managed region when it still equals the bot's previous (or new) persona; otherwise
//! it was edited by hand and is left alone unless the caller forces the write. Files
//! without any Hespa structure are never touched.

use std::path::Path;

use super::USER_CORE_START;
use super::user_core::{block_span as user_core_block_span, legacy_line_span};

/// Opening marker of the managed persona region.
pub const PERSONA_START: &str = "<!-- hespa:persona -->";
/// Closing marker of the managed persona region.
pub const PERSONA_END: &str = "<!-- /hespa:persona -->";
/// Prefix of an evolved context delta's opening marker.
const EVO_OPEN: &str = "<!-- hespa:evo:";

/// Result of writing a persona into an existing persona file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PersonaRewrite {
    /// The new file content.
    Updated(String),
    /// The file already carries the persona.
    Unchanged,
    /// The persona text differs from the previous persona: edited by hand.
    HandEdited,
    /// No Hespa structure at all: a file the user (or a project) wrote.
    Unmanaged,
}

/// `persona` trimmed, with the region markers neutralized.
fn persona_body(persona: &str) -> String {
    persona
        .replace(PERSONA_START, "")
        .replace(PERSONA_END, "")
        .trim()
        .to_owned()
}

/// The managed persona region (bare markers for an empty persona).
pub(crate) fn persona_block(persona: &str) -> String {
    let body = persona_body(persona);
    if body.is_empty() {
        format!("{PERSONA_START}\n{PERSONA_END}")
    } else {
        format!("{PERSONA_START}\n{body}\n{PERSONA_END}")
    }
}

/// Content of a freshly seeded persona file. The User Core markers are bare:
/// `sync_workspace_user_core` fills them (inline, or a reference to the git-excluded copy
/// inside a git work tree).
pub(crate) fn render_persona_file(bot_name: &str, persona: &str) -> String {
    format!(
        "# {bot_name}\n\n{}\n\n{USER_CORE_START}\n{}\n",
        persona_block(persona),
        super::USER_CORE_END
    )
}

/// Whitespace-insensitive form used to compare persona texts.
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Byte range of the managed persona region (markers included).
fn persona_span(text: &str) -> Option<(usize, usize)> {
    let start = text.find(PERSONA_START)?;
    let rel_end = text[start..].find(PERSONA_END)?;
    Some((start, start + rel_end + PERSONA_END.len()))
}

/// Start of the first Hespa marker at or after `from` (User Core block, legacy User Core
/// import line, or evolved context delta).
fn first_marker_from(text: &str, from: usize, user_md_path: &Path) -> Option<usize> {
    let rest = &text[from..];
    [
        rest.find(USER_CORE_START),
        rest.find(EVO_OPEN),
        legacy_line_span(rest, user_md_path).map(|(s, _)| s),
    ]
    .into_iter()
    .flatten()
    .min()
    .map(|pos| from + pos)
}

/// Whether `text` is a persona file Hespa does not manage: non-empty, without the persona
/// region and without any other Hespa block (typically a project's own `CLAUDE.md` /
/// `AGENTS.md`). Hespa never writes into such a file.
pub(crate) fn is_unmanaged_persona_text(text: &str, user_md_path: &Path) -> bool {
    !text.trim().is_empty()
        && persona_span(text).is_none()
        && !has_hespa_structure(text, user_md_path)
}

/// Whether `text` carries any structure Hespa writes into persona files.
fn has_hespa_structure(text: &str, user_md_path: &Path) -> bool {
    user_core_block_span(text).is_some()
        || text.contains(EVO_OPEN)
        || legacy_line_span(text, user_md_path).is_some()
}

/// Byte offset just past the `# ...` heading when the first non-blank line is a level-1
/// heading, else 0.
fn after_heading(text: &str) -> usize {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() {
            offset += line.len();
            continue;
        }
        return if line.trim_start().starts_with("# ") {
            offset + line.len()
        } else {
            0
        };
    }
    0
}

/// Writes `new_persona` into the persona file content `existing`.
///
/// - Managed region present: only its content is replaced.
/// - Legacy file (Hespa markers, no persona region): the text between the heading and the
///   first Hespa marker becomes the managed region if it equals `old_persona` or
///   `new_persona` (whitespace-insensitive) or `force` is set; otherwise
///   [`PersonaRewrite::HandEdited`].
/// - No Hespa structure: [`PersonaRewrite::Unmanaged`], even with `force`.
pub(crate) fn rewrite_persona(
    existing: &str,
    old_persona: &str,
    new_persona: &str,
    user_md_path: &Path,
    force: bool,
) -> PersonaRewrite {
    let block = persona_block(new_persona);
    if let Some((start, end)) = persona_span(existing) {
        if existing[start..end] == block {
            return PersonaRewrite::Unchanged;
        }
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..start]);
        out.push_str(&block);
        out.push_str(&existing[end..]);
        return PersonaRewrite::Updated(out);
    }
    if !has_hespa_structure(existing, user_md_path) {
        return PersonaRewrite::Unmanaged;
    }
    let start = after_heading(existing);
    let end = first_marker_from(existing, start, user_md_path).unwrap_or(existing.len());
    let region = normalize(&existing[start..end]);
    let matches = region == normalize(old_persona) || region == normalize(new_persona);
    if !matches && !force {
        return PersonaRewrite::HandEdited;
    }
    let prefix = existing[..start].trim_end();
    let suffix = &existing[end..];
    let mut out = String::with_capacity(existing.len() + block.len() + 4);
    out.push_str(prefix);
    if !prefix.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&block);
    if suffix.is_empty() {
        out.push('\n');
    } else {
        out.push_str("\n\n");
        out.push_str(suffix);
    }
    PersonaRewrite::Updated(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn user_md() -> PathBuf {
        PathBuf::from("/data dir/shared/USER.md")
    }

    const USER_CORE: &str = "<!-- hespa:user-core -->\n- likes tea\n<!-- /hespa:user-core -->";
    const EVO_A: &str =
        "<!-- hespa:evo:aaaa1111 -->\n### Rule A\nAlways run tests.\n<!-- /hespa:evo:aaaa1111 -->";
    const EVO_B: &str =
        "<!-- hespa:evo:bbbb2222 -->\n### Rule B\nKeep diffs small.\n<!-- /hespa:evo:bbbb2222 -->";

    fn updated(r: PersonaRewrite) -> String {
        match r {
            PersonaRewrite::Updated(s) => s,
            other => panic!("expected Updated, got {other:?}"),
        }
    }

    #[test]
    fn fresh_file_layout() {
        assert_eq!(
            render_persona_file("Ada", "  Be terse.  "),
            "# Ada\n\n<!-- hespa:persona -->\nBe terse.\n<!-- /hespa:persona -->\n\n<!-- hespa:user-core -->\n<!-- /hespa:user-core -->\n"
        );
        assert!(
            render_persona_file("Ada", "")
                .contains("<!-- hespa:persona -->\n<!-- /hespa:persona -->")
        );
        // Markers inside the persona cannot break the region.
        let tricky = persona_block("a <!-- /hespa:persona --> b");
        assert_eq!(tricky.matches(PERSONA_END).count(), 1);
    }

    #[test]
    fn managed_region_edit_keeps_evo_user_core_and_user_text_byte_identical() {
        let before = format!(
            "# Ada\n\n{}\n\n{USER_CORE}\n\n{EVO_A}\n\nMy own note.\n\n{EVO_B}\n",
            persona_block("Old persona.")
        );
        let after = updated(rewrite_persona(
            &before,
            "Old persona.",
            "New persona.",
            &user_md(),
            false,
        ));
        let tail = before
            .split_once(PERSONA_END)
            .map(|(_, t)| t)
            .unwrap_or_default();
        assert!(
            after.ends_with(tail),
            "everything after the region is byte-identical"
        );
        assert!(
            after.starts_with(
                "# Ada\n\n<!-- hespa:persona -->\nNew persona.\n<!-- /hespa:persona -->"
            )
        );
        assert!(!after.contains("Old persona."));
        // The managed region is Hespa's: it is replaced even if its text drifted.
        let drifted = before.replace("Old persona.", "Something else");
        assert!(
            updated(rewrite_persona(
                &drifted,
                "Old persona.",
                "New",
                &user_md(),
                false
            ))
            .contains("\nNew\n")
        );
        // Same persona: nothing to write.
        assert_eq!(
            rewrite_persona(&after, "Old persona.", "New persona.", &user_md(), false),
            PersonaRewrite::Unchanged
        );
    }

    #[test]
    fn legacy_default_with_evo_deltas_is_migrated() {
        let before =
            format!("# Ada\n\nOld   persona,\nwrapped.\n\n{USER_CORE}\n\n{EVO_A}\n\n{EVO_B}\n");
        let after = updated(rewrite_persona(
            &before,
            "Old persona, wrapped.",
            "New persona.",
            &user_md(),
            false,
        ));
        assert_eq!(
            after,
            format!(
                "# Ada\n\n<!-- hespa:persona -->\nNew persona.\n<!-- /hespa:persona -->\n\n{USER_CORE}\n\n{EVO_A}\n\n{EVO_B}\n"
            )
        );
        // Evo block directly after the persona (no User Core block) and the legacy import.
        let evo_only = format!("# Ada\n\nOld.\n\n{EVO_A}\n");
        assert!(
            updated(rewrite_persona(
                &evo_only,
                "Old.",
                "New.",
                &user_md(),
                false
            ))
            .ends_with(&format!("<!-- /hespa:persona -->\n\n{EVO_A}\n"))
        );
        let legacy_line = "# Ada\n\nOld.\n\n@/data dir/shared/USER.md\n";
        assert_eq!(
            updated(rewrite_persona(
                legacy_line,
                "Old.",
                "New.",
                &user_md(),
                false
            )),
            "# Ada\n\n<!-- hespa:persona -->\nNew.\n<!-- /hespa:persona -->\n\n@/data dir/shared/USER.md\n"
        );
        // Empty legacy persona.
        let empty = format!("# Ada\n\n{USER_CORE}\n");
        assert!(updated(rewrite_persona(&empty, "", "New.", &user_md(), false))
            .starts_with("# Ada\n\n<!-- hespa:persona -->\nNew.\n<!-- /hespa:persona -->\n\n<!-- hespa:user-core -->"));
        // Already carrying the new persona (e.g. edited by hand to match): still migrated.
        let new_already = format!("# Ada\n\nNew.\n\n{USER_CORE}\n");
        assert!(matches!(
            rewrite_persona(&new_already, "Old.", "New.", &user_md(), false),
            PersonaRewrite::Updated(_)
        ));
    }

    #[test]
    fn hand_edited_legacy_file_is_untouched_unless_forced() {
        let before = format!("# Ada\n\nOld.\n\nPlus my own rules.\n\n{USER_CORE}\n\n{EVO_A}\n");
        assert_eq!(
            rewrite_persona(&before, "Old.", "New.", &user_md(), false),
            PersonaRewrite::HandEdited
        );
        let forced = updated(rewrite_persona(&before, "Old.", "New.", &user_md(), true));
        assert_eq!(
            forced,
            format!(
                "# Ada\n\n<!-- hespa:persona -->\nNew.\n<!-- /hespa:persona -->\n\n{USER_CORE}\n\n{EVO_A}\n"
            )
        );
    }

    #[test]
    fn files_without_hespa_structure_are_never_touched() {
        for text in [
            "# Project\n\nOld.\n",
            "Old.\n",
            "",
            "# Ada\n\nOld.\n\nmore\n",
        ] {
            assert_eq!(
                rewrite_persona(text, "Old.", "New.", &user_md(), true),
                PersonaRewrite::Unmanaged,
                "{text:?}"
            );
        }
    }
}
