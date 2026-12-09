//! Full-output pager (`Modal::OutputPager`): complete tool input / diff / result or
//! thought text, soft-wrapped, with search highlighting and a position footer.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use unicode_width::UnicodeWidthChar;

use super::{centered_rect, modal_block, truncate};
use crate::app::{AppState, OutputPager, PagerLineKind};
use crate::theme::Theme;

/// Splits `text` into chunks of at most `width` display columns (always at least one).
fn wrap_columns(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in text.chars() {
        let ch = if ch == '\t' { ' ' } else { ch };
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cur_w + w > width && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(ch);
        cur_w += w;
    }
    out.push(cur);
    out
}

/// Spans for one wrapped chunk with case-insensitive `needle` matches highlighted.
fn highlight(chunk: &str, needle: &str, base: Style, hit: Style) -> Vec<Span<'static>> {
    if needle.is_empty() {
        return vec![Span::styled(chunk.to_owned(), base)];
    }
    let lower = chunk.to_lowercase();
    // Lowercasing can change byte lengths (e.g. some non-ASCII letters); only highlight
    // when offsets stay aligned.
    if lower.len() != chunk.len() {
        return vec![Span::styled(chunk.to_owned(), base)];
    }
    let mut spans = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = lower.get(pos..).and_then(|rest| rest.find(needle)) {
        let start = pos + found;
        let end = start + needle.len();
        if start > pos {
            spans.push(Span::styled(
                chunk.get(pos..start).unwrap_or_default().to_owned(),
                base,
            ));
        }
        spans.push(Span::styled(
            chunk.get(start..end).unwrap_or_default().to_owned(),
            hit,
        ));
        pos = end;
    }
    if pos < chunk.len() {
        spans.push(Span::styled(
            chunk.get(pos..).unwrap_or_default().to_owned(),
            base,
        ));
    }
    spans
}

fn line_style(kind: PagerLineKind, t: &Theme) -> (Style, &'static str) {
    match kind {
        PagerLineKind::Section => (
            Style::default()
                .fg(t.accent_secondary)
                .add_modifier(Modifier::BOLD),
            "",
        ),
        PagerLineKind::Plain => (Style::default().fg(t.text), "  "),
        PagerLineKind::Added => (Style::default().fg(t.success).bg(t.diff_add_bg), "+ "),
        PagerLineKind::Removed => (Style::default().fg(t.danger).bg(t.diff_del_bg), "- "),
        PagerLineKind::Error => (Style::default().fg(t.danger), "  "),
    }
}

pub(super) fn draw_output_pager(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    pager: &OutputPager,
) {
    let t = &state.theme;
    let popup = centered_rect(
        area.width.saturating_sub(4).max(40),
        area.height.saturating_sub(2).max(8),
        area,
    );
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let title = format!("Full output · {}", truncate(&pager.title, 60));
    let block = modal_block(&title, t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height < 2 || inner.width < 4 {
        return;
    }
    let body_h = inner.height.saturating_sub(1);
    state.last_pager_height.set(body_h);
    let gutter = pager.lines.len().to_string().len();
    let text_w = (inner.width as usize).saturating_sub(gutter + 4).max(1);
    let needle = pager.query.to_lowercase();
    let current_line = pager.matches.get(pager.current_match).copied();
    let hit_style = Style::default()
        .fg(t.bg)
        .bg(t.warning)
        .add_modifier(Modifier::BOLD);

    let mut rows: Vec<Line<'static>> = Vec::with_capacity(body_h as usize);
    'outer: for (idx, line) in pager.lines.iter().enumerate().skip(pager.scroll) {
        let (base, sign) = line_style(line.kind, t);
        let is_current = current_line == Some(idx);
        let gutter_style = if is_current {
            Style::default().fg(t.warning).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.text_muted)
        };
        for (n, chunk) in wrap_columns(&line.text, text_w).into_iter().enumerate() {
            if rows.len() >= body_h as usize {
                break 'outer;
            }
            let num = if n == 0 {
                format!("{:>gutter$} ", idx + 1)
            } else {
                format!("{:>gutter$} ", "")
            };
            let mut spans = vec![
                Span::styled(num, gutter_style),
                Span::styled(if n == 0 { sign } else { "  " }, base),
            ];
            spans.extend(highlight(&chunk, &needle, base, hit_style));
            let mut row = Line::from(spans);
            if is_current {
                row = row.style(Style::default().bg(t.surface_active));
            }
            rows.push(row);
        }
    }
    frame.render_widget(
        Paragraph::new(rows),
        Rect {
            height: body_h,
            ..inner
        },
    );

    let footer_area = Rect {
        y: inner.y.saturating_add(body_h),
        height: 1,
        ..inner
    };
    let total = pager.lines.len();
    let position = format!(
        " {}/{} ",
        (pager.scroll + 1).min(total.max(1)),
        total.max(1)
    );
    let footer = if let Some(input) = &pager.search_input {
        Line::from(vec![
            Span::styled(
                " /",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{input}▏"), Style::default().fg(t.text)),
            Span::styled(
                "   Enter search · Esc cancel",
                Style::default().fg(t.text_muted),
            ),
        ])
    } else {
        let mut spans = vec![Span::styled(position, Style::default().fg(t.text))];
        if !pager.query.is_empty() {
            let label = if pager.matches.is_empty() {
                format!(" \"{}\" no match ", pager.query)
            } else {
                format!(
                    " \"{}\" {}/{} ",
                    pager.query,
                    pager.current_match + 1,
                    pager.matches.len()
                )
            };
            spans.push(Span::styled(label, Style::default().fg(t.warning)));
        }
        spans.push(Span::styled(
            "  j/k scroll · Space/b page · g/G top/end · / search · n/N next/prev · c copy · Esc close",
            Style::default().fg(t.text_muted),
        ));
        Line::from(spans)
    };
    frame.render_widget(Paragraph::new(footer), footer_area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_columns_splits_by_display_width_and_keeps_empty_lines() {
        assert_eq!(wrap_columns("", 4), vec![String::new()]);
        assert_eq!(wrap_columns("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap_columns("日本語", 4), vec!["日本", "語"]);
    }

    #[test]
    fn highlight_marks_every_case_insensitive_match() {
        let base = Style::default();
        let hit = Style::default().add_modifier(Modifier::BOLD);
        let spans = highlight("Error: error here", "error", base, hit);
        let hits: Vec<_> = spans
            .iter()
            .filter(|s| s.style == hit)
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(hits, vec!["Error", "error"]);
    }
}
