//! Endpoint bot form (`Modal::EndpointBot`) and endpoint model switch
//! (`Modal::EndpointModels`).

use hespa_proto::endpoint_host;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use uuid::Uuid;

use super::readiness::{permission_choice_label, permission_explainer};
use super::{centered_rect, modal_block, modal_field, modal_hint, modal_selector, truncate};
use crate::app::endpoint_bots::{
    FIELD_KEY, FIELD_MODEL, FIELD_NAME, FIELD_RIGHTS, FIELD_URL, FIELD_WORKSPACE,
};
use crate::app::{AppState, EndpointBotForm, EndpointPicker, PERMISSION_CHOICES};
use crate::theme::Theme;

fn muted(text: impl Into<String>, t: &Theme) -> Line<'static> {
    Line::from(Span::styled(text.into(), Style::default().fg(t.text_muted)))
}

/// Status line of the model list: loading, error, or counts.
fn list_status(state: &AppState, t: &Theme) -> Line<'static> {
    let list = &state.endpoint_models;
    if list.loading {
        return muted("  Loading models…", t);
    }
    if let Some(err) = &list.error {
        return Line::from(Span::styled(
            format!("  {err}"),
            Style::default().fg(t.danger),
        ));
    }
    if list.models.is_empty() {
        return muted("  No models loaded yet: Ctrl+R to fetch", t);
    }
    let no_tools = list.without_tools();
    let mut spans = vec![Span::styled(
        format!(
            "  {} models at {}{}",
            list.models.len(),
            endpoint_host(&list.base_url),
            if list.cached { " (cached)" } else { "" }
        ),
        Style::default().fg(t.text_muted),
    )];
    if no_tools > 0 {
        spans.push(Span::styled(
            format!(" · {no_tools} without tool calling"),
            Style::default().fg(t.warning),
        ));
    }
    Line::from(spans)
}

/// Search line plus the filtered model rows, scrolled to keep the selection visible.
fn picker_lines(
    state: &AppState,
    picker: &EndpointPicker,
    current: Option<&str>,
    max_rows: usize,
    width: usize,
    t: &Theme,
) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(vec![
            Span::styled("  Search  ", Style::default().fg(t.text_muted)),
            Span::styled(
                format!("{}▏", picker.query),
                Style::default()
                    .fg(t.text)
                    .bg(t.surface_active)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        list_status(state, t),
        Line::from(""),
    ];
    let filtered = state.filtered_endpoint_models(&picker.query);
    let models = &state.endpoint_models.models;
    if filtered.is_empty() && !picker.query.trim().is_empty() && !state.endpoint_models.loading {
        lines.push(muted(
            format!(
                "  No match: Enter uses `{}` as the model id",
                picker.query.trim()
            ),
            t,
        ));
    }
    let selected = picker.selected.min(filtered.len().saturating_sub(1));
    let start = selected.saturating_sub(max_rows.saturating_sub(1));
    for (pos, idx) in filtered.iter().enumerate().skip(start).take(max_rows) {
        let Some(m) = models.get(*idx) else { continue };
        let is_sel = pos == selected;
        let is_cur = current == Some(m.id.as_str());
        let hint = m.capability_hint();
        let id_w = width.saturating_sub(hint.chars().count() + 8).clamp(12, 44);
        let id = truncate(&m.id, id_w);
        let pad = id_w.saturating_sub(id.chars().count());
        lines.push(Line::from(vec![
            Span::styled(
                if is_sel { " ▸ " } else { "   " },
                Style::default().fg(t.accent),
            ),
            Span::styled(
                id,
                Style::default()
                    .fg(if is_sel { t.accent } else { t.text })
                    .add_modifier(if is_sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::raw(" ".repeat(pad + 2)),
            Span::styled(
                hint,
                Style::default().fg(if m.lacks_tools() {
                    t.warning
                } else {
                    t.text_muted
                }),
            ),
            Span::styled(
                if is_cur { "  ● active" } else { "" },
                Style::default().fg(t.success),
            ),
        ]));
    }
    if filtered.len() > max_rows {
        lines.push(muted(
            format!(
                "   {} of {} shown",
                max_rows.min(filtered.len()),
                filtered.len()
            ),
            t,
        ));
    }
    lines
}

pub(super) fn draw_endpoint_bot(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    form: &EndpointBotForm,
) {
    let t = &state.theme;
    let title = if form.is_edit() {
        " Edit Endpoint Bot "
    } else {
        " New Endpoint Bot · OpenAI-compatible "
    };
    if let Some(picker) = &form.picker {
        let max_rows = area.height.saturating_sub(14).clamp(4, 18) as usize;
        let popup = centered_rect(84, max_rows as u16 + 9, area);
        state.last_floating_modal_rect.set(popup);
        frame.render_widget(Clear, popup);
        let width = popup.width.saturating_sub(4) as usize;
        let mut lines = vec![Line::from("")];
        lines.extend(picker_lines(
            state,
            picker,
            Some(form.model.as_str()),
            max_rows,
            width,
            t,
        ));
        lines.push(Line::from(""));
        lines.push(modal_hint(
            "Type to filter   ↑/↓ select   Enter pick   Ctrl+R refresh   Esc back",
            t,
        ));
        frame.render_widget(
            Paragraph::new(lines).block(modal_block(" Pick a model ", t)),
            popup,
        );
        return;
    }

    let mut lines = vec![Line::from("")];
    if form.is_edit() {
        lines.push(Line::from(Span::styled(
            format!("  {}", form.name),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
    } else {
        lines.push(modal_field("Name", &form.name, form.field == FIELD_NAME, t));
        lines.push(Line::from(""));
        lines.push(modal_field(
            "Workspace",
            &form.workspace,
            form.field == FIELD_WORKSPACE,
            t,
        ));
        lines.push(Line::from(""));
    }
    let url_shown = if form.base_url.is_empty() && form.field != FIELD_URL {
        "https://api.example.com/v1".to_owned()
    } else {
        form.base_url.clone()
    };
    lines.push(modal_field(
        "Base URL",
        &url_shown,
        form.field == FIELD_URL,
        t,
    ));
    lines.push(Line::from(""));
    let key_shown = if form.api_key.char_count() > 0 {
        "•".repeat(form.api_key.char_count().min(24))
    } else if form.clear_key {
        "removed on save (keyless)".to_owned()
    } else if form.is_edit() {
        format!("{} · type to replace", form.key_label)
    } else {
        String::new()
    };
    lines.push(modal_field(
        "API key",
        &key_shown,
        form.field == FIELD_KEY,
        t,
    ));
    lines.push(muted(
        if form.is_edit() {
            "  Stored in <data_dir>/secrets.env (0600). Del removes the stored key."
        } else {
            "  Optional for local servers. Stored in <data_dir>/secrets.env (0600)."
        },
        t,
    ));
    lines.push(Line::from(""));
    let model_shown = if form.model.is_empty() && form.field != FIELD_MODEL {
        "Enter to pick from the endpoint".to_owned()
    } else {
        form.model.clone()
    };
    lines.push(modal_field(
        "Model",
        &model_shown,
        form.field == FIELD_MODEL,
        t,
    ));
    let selected = state
        .endpoint_models
        .models
        .iter()
        .find(|m| m.id == form.model.trim());
    match selected {
        Some(m) if m.lacks_tools() => lines.push(Line::from(Span::styled(
            "  This model cannot call tools: agent turns need tool calling.",
            Style::default().fg(t.warning),
        ))),
        Some(m) => lines.push(muted(format!("  {}", m.capability_hint()), t)),
        None => lines.push(Line::from("")),
    }
    lines.push(Line::from(""));
    let perm = PERMISSION_CHOICES
        .get(form.perm_idx)
        .copied()
        .unwrap_or(hespa_proto::DEFAULT_PERMISSION_MODE);
    lines.push(modal_selector(
        "Permissions",
        &permission_choice_label(perm),
        form.field == FIELD_RIGHTS,
        t,
    ));
    lines.extend(permission_explainer(perm, 72, t));
    lines.push(Line::from(""));
    if hespa_proto::endpoint_readiness(&state.engines).blocks_creation() {
        lines.push(Line::from(Span::styled(
            "  OpenCode is not on PATH: endpoint bots run on it and cannot start without it.",
            Style::default().fg(t.danger),
        )));
        lines.push(Line::from(vec![
            Span::styled("    install: ", Style::default().fg(t.text_muted)),
            Span::styled(
                hespa_proto::OPENCODE_INSTALL_COMMAND,
                Style::default().fg(t.text),
            ),
            Span::styled(
                "  (or see opencode.ai)",
                Style::default().fg(t.text_muted),
            ),
        ]));
    }
    lines.push(modal_hint(
        if form.is_edit() {
            "Tab next   Enter on Model: pick   Ctrl+R refresh   Enter save   Esc cancel"
        } else {
            "Tab next   Enter on Model: pick   Ctrl+R refresh   Enter create   Esc cancel"
        },
        t,
    ));
    let popup = centered_rect(76, lines.len() as u16 + 2, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    frame.render_widget(Paragraph::new(lines).block(modal_block(title, t)), popup);
}

pub(super) fn draw_endpoint_switch(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    bot_id: Uuid,
    picker: &EndpointPicker,
) {
    let t = &state.theme;
    let current = state
        .bots
        .iter()
        .find(|b| b.id == bot_id)
        .and_then(|b| b.model.as_deref());
    let max_rows = area.height.saturating_sub(14).clamp(4, 18) as usize;
    let popup = centered_rect(84, max_rows as u16 + 9, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let width = popup.width.saturating_sub(4) as usize;
    let mut lines = vec![Line::from("")];
    lines.extend(picker_lines(state, picker, current, max_rows, width, t));
    lines.push(Line::from(""));
    lines.push(modal_hint(
        "Type to filter   ↑/↓ select   Enter switch   Ctrl+R refresh   Esc cancel",
        t,
    ));
    let title = format!(
        " Switch Model · {} ",
        endpoint_host(&state.endpoint_models.base_url)
    );
    frame.render_widget(Paragraph::new(lines).block(modal_block(&title, t)), popup);
}
