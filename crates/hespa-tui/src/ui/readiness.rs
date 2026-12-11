//! Plain-language lines shared by the bot-creation modals (Onboarding, New Bot, Edit Bot,
//! endpoint form): what a permission mode lets the bot do without asking, and whether the
//! selected engine can run (with the command that fixes it).

use hespa_proto::{DEFAULT_PERMISSION_MODE, EngineReadiness, PermissionMode};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::truncate;
use crate::theme::Theme;

/// Indent of the explanation lines under a selector.
const INDENT: &str = "    ";

/// Selector value for a permission mode; the default mode says so.
pub(crate) fn permission_choice_label(mode: PermissionMode) -> String {
    if mode == DEFAULT_PERMISSION_MODE {
        format!("{} · default", mode.label())
    } else {
        mode.label().to_owned()
    }
}

/// The mode's one-sentence description, wrapped to `width` columns (popup inner width).
pub(crate) fn permission_explainer(
    mode: PermissionMode,
    width: usize,
    t: &Theme,
) -> Vec<Line<'static>> {
    wrap_words(
        mode.plain_description(),
        width.saturating_sub(INDENT.len() + 1),
    )
    .into_iter()
    .map(|l| {
        Line::from(Span::styled(
            format!("{INDENT}{l}"),
            Style::default().fg(t.text_muted),
        ))
    })
    .collect()
}

/// Status lines for the selected engine: `✓ ready`, `⚠ … not signed in` + sign-in
/// command, `✗ not installed` + install command. Nothing when the daemon has not
/// reported the engine.
pub(crate) fn readiness_lines(
    readiness: EngineReadiness,
    fix: Option<&str>,
    width: usize,
    t: &Theme,
) -> Vec<Line<'static>> {
    let cmd_width = width.saturating_sub(INDENT.len() + 12);
    let fix_line = |verb: &str| {
        fix.map(|cmd| {
            Line::from(vec![
                Span::styled(
                    format!("{INDENT}  {verb}: "),
                    Style::default().fg(t.text_muted),
                ),
                Span::styled(truncate(cmd, cmd_width), Style::default().fg(t.text)),
            ])
        })
    };
    let status = |text: &str, color| {
        Line::from(Span::styled(
            format!("{INDENT}{text}"),
            Style::default().fg(color),
        ))
    };
    match readiness {
        EngineReadiness::Unknown => Vec::new(),
        EngineReadiness::Ready => vec![status("✓ ready", t.success)],
        EngineReadiness::NeedsSignIn => {
            let mut out = vec![status("⚠ installed, but no sign-in detected", t.warning)];
            out.extend(fix_line("sign in"));
            out
        }
        EngineReadiness::NotInstalled => {
            let mut out = vec![status("✗ not installed: a bot on it cannot run", t.danger)];
            out.extend(fix_line("install"));
            out
        }
    }
}

/// Greedy word wrap to `width` display columns (at least one line).
pub(crate) fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let needed = UnicodeWidthStr::width(line.as_str())
            + usize::from(!line.is_empty())
            + UnicodeWidthStr::width(word);
        if !line.is_empty() && needed > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    out.push(line);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_and_labels() {
        assert_eq!(wrap_words("a bb ccc dddd", 8), vec!["a bb ccc", "dddd"]);
        assert_eq!(
            permission_choice_label(PermissionMode::BypassPermissions),
            "Autonomous (bypass) · default"
        );
        assert_eq!(
            permission_choice_label(PermissionMode::Manual),
            "Ask first (manual)"
        );
        let t = Theme::neutral();
        assert!(readiness_lines(EngineReadiness::Unknown, None, 60, &t).is_empty());
        assert_eq!(
            readiness_lines(EngineReadiness::NotInstalled, Some("npm i -g x"), 60, &t).len(),
            2
        );
    }
}
