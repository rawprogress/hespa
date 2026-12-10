//! Linked chat identities dialog (`/identity`).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use super::{centered_rect, modal_block, modal_hint};
use crate::app::AppState;

pub(super) fn draw_identities_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    selected: usize,
) {
    let t = &state.theme;
    let rows = state.identity_rows();
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            "Linked identities share the routed session; replies go to the chat used last.",
            Style::default().fg(t.text_muted),
        )),
        Line::from(""),
    ];
    if rows.is_empty() {
        lines.push(Line::from(Span::styled(
            "No linked identities yet.",
            Style::default().fg(t.text),
        )));
    }
    let mut last_group = None;
    for (idx, (group, identity)) in rows.iter().enumerate() {
        if last_group != Some(*group) {
            if last_group.is_some() {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(
                format!("Person {}", group + 1),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )));
            last_group = Some(*group);
        }
        let is_sel = idx == selected;
        let marker = if is_sel { "› " } else { "  " };
        let style = if is_sel {
            Style::default()
                .fg(t.accent)
                .bg(t.surface_active)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.text)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{marker}{:<9}", identity.channel.as_str()), style),
            Span::styled(identity.external_id.clone(), style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(modal_hint(
        "Link: /identity link telegram:123 slack:U0123 discord:456",
        t,
    ));
    lines.push(modal_hint(
        "↑↓ select · u unlink · r refresh · Esc close",
        t,
    ));

    let height = (lines.len() as u16 + 4).min(area.height.saturating_sub(2));
    let popup = centered_rect(76, height, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block("Linked identities", t);
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        popup,
    );
}
