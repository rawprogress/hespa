//! Curated MCP/skill catalog tab inside the Library view and the floating recipe
//! gallery dialog (onboarding step 3, `/recipes`).

use hespa_proto::{CatalogEntry, LibraryItemKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use super::{centered_rect, modal_block, modal_hint, truncate};
use crate::app::AppState;
use crate::theme::Theme;

fn missing_label(entry: &CatalogEntry) -> String {
    let mut parts: Vec<String> = entry.missing_bins.clone();
    parts.extend(entry.missing_env.iter().map(|e| format!("${e}")));
    format!("needs {}", parts.join(", "))
}

fn status_span(entry: &CatalogEntry, bg: ratatui::style::Color, t: &Theme) -> Span<'static> {
    if entry.installed {
        Span::styled("added   ", Style::default().fg(t.accent).bg(bg))
    } else if entry.available {
        Span::styled("ready   ", Style::default().fg(t.success).bg(bg))
    } else {
        Span::styled("missing ", Style::default().fg(t.warning).bg(bg))
    }
}

/// Catalog list (top) with the selected recipe's details (bottom).
pub(super) fn draw_catalog_tab(
    frame: &mut Frame<'_>,
    body: Rect,
    hint: Rect,
    state: &AppState,
    selected: usize,
) {
    let t = &state.theme;
    let entries = state.catalog_view();
    let selected = selected.min(entries.len().saturating_sub(1));
    let row_w = usize::from(body.width);
    let name_w = 20usize;
    let desc_w = row_w.saturating_sub(name_w + 26).max(10);
    let ready = entries.iter().filter(|e| e.available).count();

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                "  Catalog",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {} recipes · {ready} ready on this host", entries.len()),
                Style::default().fg(t.text_muted),
            ),
        ]),
        Line::from(""),
    ];
    for (i, entry) in entries.iter().enumerate() {
        let is_sel = i == selected;
        let bg = if is_sel { t.surface_active } else { t.bg };
        let kind_color = match entry.recipe.kind {
            LibraryItemKind::Skill => t.accent_secondary,
            LibraryItemKind::Mcp => t.tool_accent,
        };
        lines.push(
            Line::from(vec![
                Span::styled(
                    if is_sel { " ▎ " } else { "   " },
                    Style::default().fg(t.text).bg(bg),
                ),
                status_span(entry, bg, t),
                Span::styled(
                    format!("{:<5} ", entry.recipe.kind.as_str()),
                    Style::default()
                        .fg(kind_color)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<name_w$} ", truncate(&entry.recipe.name, name_w)),
                    Style::default()
                        .fg(t.text)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate(&entry.recipe.description, desc_w),
                    Style::default().fg(t.text_muted).bg(bg),
                ),
            ])
            .style(Style::default().bg(bg)),
        );
    }

    if let Some(entry) = entries.get(selected) {
        let r = &entry.recipe;
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  {} · {}", r.name, r.category),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )));
        let label = |k: &str| Span::styled(format!("  {k:<9}"), Style::default().fg(t.text_muted));
        if !entry.available {
            lines.push(Line::from(vec![
                label("Status"),
                Span::styled(missing_label(entry), Style::default().fg(t.warning)),
            ]));
        }
        if !r.requires_bins.is_empty() {
            lines.push(Line::from(vec![
                label("Needs"),
                Span::styled(r.requires_bins.join(", "), Style::default().fg(t.text)),
            ]));
        }
        if !r.requires_env.is_empty() {
            lines.push(Line::from(vec![
                label("Env"),
                Span::styled(r.requires_env.join(", "), Style::default().fg(t.text)),
            ]));
        }
        lines.push(Line::from(vec![
            label("Install"),
            Span::styled(r.install_hint.clone(), Style::default().fg(t.text)),
        ]));
        lines.push(Line::from(vec![
            label("Setup"),
            Span::styled(r.setup_hint.clone(), Style::default().fg(t.text)),
        ]));
        lines.push(Line::from(vec![
            label("Docs"),
            Span::styled(r.homepage.clone(), Style::default().fg(t.accent)),
        ]));
    }

    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(t.bg))
            .wrap(Wrap { trim: false }),
        body,
    );
    frame.render_widget(
        Paragraph::new(modal_hint(
            "↑/↓ select   Enter add to library   r refresh   Esc back",
            t,
        )),
        hint,
    );
}

/// Floating recipe gallery: pick ready-made routines for a bot.
pub(super) fn draw_recipe_gallery(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    bot_name: Option<&str>,
    selected: usize,
    picked: &[bool],
) {
    let t = &state.theme;
    let recipes = state.gallery_view();
    let height = u16::try_from(recipes.len() * 2 + 10).unwrap_or(24);
    let popup = centered_rect(84, height, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Routine recipes ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let target = bot_name
        .map(str::to_owned)
        .or_else(|| state.active_bot().map(|b| b.name.clone()))
        .unwrap_or_else(|| "no bot".to_owned());
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled(
                if bot_name.is_some() {
                    "  Step 3 of 3 · Ready-made routines"
                } else {
                    "  Ready-made routines"
                },
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" for `{target}` — optional, edit later in Routines"),
                Style::default().fg(t.text_muted),
            ),
        ]),
        Line::from(""),
    ];
    let w = usize::from(inner.width).saturating_sub(10).max(10);
    let selected = selected.min(recipes.len().saturating_sub(1));
    let target_id = state.gallery_target_bot(bot_name).map(|(id, _)| id);
    for (i, entry) in recipes.iter().enumerate() {
        let is_sel = i == selected;
        let bg = if is_sel { t.surface_active } else { t.bg };
        let on = picked.get(i).copied().unwrap_or(false);
        let mut spans = vec![
            Span::styled(
                if is_sel { " ▎ " } else { "   " },
                Style::default().fg(t.text).bg(bg),
            ),
            Span::styled(
                if on { "[✓] " } else { "[ ] " },
                Style::default()
                    .fg(if on { t.success } else { t.text_muted })
                    .bg(bg),
            ),
            Span::styled(
                format!("{:<24}", entry.recipe.name),
                Style::default()
                    .fg(t.text)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                entry.recipe.schedule_label.clone(),
                Style::default().fg(t.text_muted).bg(bg),
            ),
        ];
        if target_id.is_some_and(|id| state.has_recipe_job(id, &entry.recipe.id)) {
            spans.push(Span::styled(
                "  added",
                Style::default().fg(t.success).bg(bg),
            ));
        } else if !entry.available {
            spans.push(Span::styled(
                format!("  needs {}", entry.missing_bins.join(", ")),
                Style::default().fg(t.warning).bg(bg),
            ));
        }
        lines.push(Line::from(spans).style(Style::default().bg(bg)));
        lines.push(Line::from(Span::styled(
            format!("       {}", truncate(&entry.recipe.description, w)),
            Style::default().fg(t.text_muted),
        )));
    }
    lines.push(Line::from(""));
    lines.push(modal_hint(
        "↑/↓ select   Space pick   Enter create picked   Esc skip",
        t,
    ));
    frame.render_widget(Paragraph::new(lines), inner);
}
