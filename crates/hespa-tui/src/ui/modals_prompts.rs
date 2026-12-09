//! Interactive engine prompts: the prompt bar above the composer (permission, question
//! and plan variants), the `AskUserQuestion` question modal and the `ExitPlanMode` plan
//! review card. Parity with the Web PWA prompt cards.

use hespa_proto::PendingPermission;
use hespa_proto::prompts::PromptKind;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::{centered_rect, modal_block, truncate};
use crate::app::{
    AppState, Focus, PLAN_ACTIONS, PlanDraft, PromptBarAction, PromptModalHit, QuestionDraft,
    always_allow_label, plan_summary, prompt_bar_actions, prompt_kind,
};
use crate::markdown::{render_markdown_with_width, wrap_lines};
use crate::theme::Theme;

/// Longest "always allow" rule label shown on the permission bar.
const ALWAYS_LABEL_MAX: usize = 48;

struct BarButton {
    key: &'static str,
    label: String,
    color: Color,
    action: PromptBarAction,
}

/// Prompt bar above the composer: what is pending plus one-key / clickable actions.
pub(super) fn draw_prompt_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    state.last_permission_action_hits.borrow_mut().clear();
    state.last_prompt_bar_area.set(Rect::default());
    let t = &state.theme;
    let Some(perm) = state.active_pending_permission() else {
        return;
    };
    state.last_prompt_bar_area.set(area);
    let kind = prompt_kind(perm);
    let focused = state.effective_focus() == Focus::Prompt;
    let (title, title_color, summary) = bar_heading(perm, kind, t);
    // Focused: accent border + key hints; unfocused: neutral border and a "Tab to focus"
    // hint, so it is always visible whether y / a / n would act.
    let (border_style, hint) = if focused {
        (
            Style::default()
                .fg(title_color)
                .add_modifier(Modifier::BOLD),
            " ←→ select · Enter run · Esc back ",
        )
    } else {
        (Style::default().fg(t.border), " Tab to focus ")
    };
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(t.bg)
                .bg(title_color)
                .add_modifier(Modifier::BOLD),
        ))
        .title_top(
            Line::from(Span::styled(
                hint,
                Style::default().fg(if focused { t.text } else { t.text_muted }),
            ))
            .right_aligned(),
        )
        .borders(Borders::ALL)
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(border_style)
        .style(Style::default().bg(t.surface_elevated));

    let action_line = if let Some(draft) = &state.permission_reject
        && draft.request_id == perm.request_id
    {
        let label = if kind == PromptKind::Question {
            " Decline reason: "
        } else {
            " Reject reason: "
        };
        Line::from(vec![
            Span::styled(
                label,
                Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{}▏", draft.reason), Style::default().fg(t.text)),
            Span::styled(
                "   Enter send · Esc cancel",
                Style::default().fg(t.text_muted),
            ),
        ])
    } else {
        let buttons = bar_buttons(perm, kind, t);
        // Plan reviews carry four actions: tighter spacing keeps them on one line.
        let gap = if kind == PromptKind::Plan {
            "  "
        } else {
            "   "
        };
        let inner_x = area.x.saturating_add(1);
        let max_x = area.x.saturating_add(area.width.saturating_sub(1));
        let action_y = area.y.saturating_add(2);
        let mut spans = vec![Span::raw(" ")];
        let mut x = inner_x.saturating_add(1);
        let mut hits = Vec::with_capacity(buttons.len());
        for (i, b) in buttons.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(gap));
                x = x.saturating_add(gap.len() as u16);
            }
            let key = format!("[{}]", b.key);
            let label = format!(" {}", b.label);
            let w = (UnicodeWidthStr::width(key.as_str()) + UnicodeWidthStr::width(label.as_str()))
                as u16;
            let visible_w = w.min(max_x.saturating_sub(x));
            if visible_w > 0 {
                hits.push((
                    Rect {
                        x,
                        y: action_y,
                        width: visible_w,
                        height: 1,
                    },
                    b.action,
                ));
            }
            x = x.saturating_add(w);
            if focused
                && i == state
                    .prompt_bar_selected
                    .min(buttons.len().saturating_sub(1))
            {
                let selected = Style::default()
                    .fg(t.bg)
                    .bg(b.color)
                    .add_modifier(Modifier::BOLD);
                spans.push(Span::styled(key, selected));
                spans.push(Span::styled(label, selected));
            } else {
                spans.push(Span::styled(
                    key,
                    Style::default().fg(b.color).add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(label, Style::default().fg(t.text_muted)));
            }
        }
        *state.last_permission_action_hits.borrow_mut() = hits;
        Line::from(spans)
    };

    let text = vec![
        Line::from(Span::styled(
            format!(" {summary}"),
            Style::default().fg(t.text),
        )),
        action_line,
    ];
    frame.render_widget(Paragraph::new(text).block(block), area);
}

fn bar_heading(perm: &PendingPermission, kind: PromptKind, t: &Theme) -> (String, Color, String) {
    match kind {
        PromptKind::Permission => (
            format!(" Permission · {} ", perm.tool_name),
            t.warning,
            perm.description
                .clone()
                .unwrap_or_else(|| "(no description)".to_owned()),
        ),
        PromptKind::Question => {
            let questions = hespa_proto::prompts::parse_questions(&perm.input);
            let header = questions
                .first()
                .map(|q| q.header.trim())
                .filter(|h| !h.is_empty())
                .unwrap_or("Input needed");
            let first = questions
                .first()
                .map(|q| q.question.clone())
                .unwrap_or_default();
            let summary = match questions.len() {
                0 | 1 => first,
                n => format!("{first}  (+{} more)", n - 1),
            };
            (
                format!(" Question · {header} "),
                t.accent_secondary,
                summary,
            )
        }
        PromptKind::Plan => (
            " Plan review ".to_owned(),
            t.accent_secondary,
            plan_summary(perm),
        ),
    }
}

fn bar_buttons(perm: &PendingPermission, kind: PromptKind, t: &Theme) -> Vec<BarButton> {
    prompt_bar_actions(perm)
        .into_iter()
        .map(|action| {
            let (key, label, color) = match (kind, action) {
                (PromptKind::Permission, PromptBarAction::AllowOnce) => {
                    ("y", "Allow once".to_owned(), t.success)
                }
                (PromptKind::Permission, PromptBarAction::AllowAlways) => (
                    "a",
                    format!(
                        "Always: {}",
                        truncate(
                            &always_allow_label(perm).unwrap_or_default(),
                            ALWAYS_LABEL_MAX
                        )
                    ),
                    t.accent,
                ),
                (PromptKind::Permission, _) => ("n", "Reject".to_owned(), t.danger),
                (PromptKind::Question, PromptBarAction::Open) => {
                    ("o", "Answer".to_owned(), t.accent_secondary)
                }
                (PromptKind::Question, _) => ("n", "Decline".to_owned(), t.danger),
                (PromptKind::Plan, PromptBarAction::Open) => {
                    ("o", "Review".to_owned(), t.accent_secondary)
                }
                (PromptKind::Plan, PromptBarAction::AllowAlways) => {
                    ("a", "Approve, auto-accept".to_owned(), t.success)
                }
                (PromptKind::Plan, PromptBarAction::AllowOnce) => {
                    ("y", "Approve, manual".to_owned(), t.accent)
                }
                (PromptKind::Plan, PromptBarAction::Reject) => {
                    ("n", "Keep planning…".to_owned(), t.danger)
                }
            };
            BarButton {
                key,
                label,
                color,
                action,
            }
        })
        .collect()
}

fn row_style(active: bool, t: &Theme) -> Style {
    if active {
        Style::default().bg(t.surface_active)
    } else {
        Style::default().bg(t.surface_elevated)
    }
}

fn hint_line(text: &str, t: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        format!("  {text}"),
        Style::default().fg(t.text_muted),
    ))
}

/// `AskUserQuestion` modal: question tabs, options (radio / checkbox), "Other…" free
/// text, and a Submit row.
pub(super) fn draw_question_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    draft: &QuestionDraft,
) {
    let t = &state.theme;
    let Some(q) = draft.current_question() else {
        return;
    };
    let width = 86u16
        .min(area.width.saturating_sub(2).max(1))
        .saturating_sub(2) as usize;
    // Body: question text, mode hint, then rows (each row may span several lines).
    let mut lines: Vec<Line<'static>> = Vec::new();
    for chunk in wrap_plain(&q.question, width.saturating_sub(3)) {
        lines.push(Line::from(Span::styled(
            format!("  {chunk}"),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )));
    }
    let mode = if q.options.is_empty() {
        "Type your answer"
    } else if q.multi_select {
        "Select all that apply"
    } else {
        "Select one"
    };
    lines.push(hint_line(mode, t));
    lines.push(Line::from(""));

    let custom = draft.custom.get(draft.current).cloned().unwrap_or_default();
    let has_custom = !custom.trim().is_empty();
    // (first line index, line count) per row, for hit-testing and scroll-to-cursor.
    let mut row_spans: Vec<(usize, usize)> = Vec::new();
    let marker = |on: bool| -> &'static str {
        match (q.multi_select, on) {
            (true, true) => "[x]",
            (true, false) => "[ ]",
            (false, true) => "(•)",
            (false, false) => "( )",
        }
    };
    for (i, opt) in q.options.iter().enumerate() {
        let active = draft.cursor == i;
        let on = draft.is_option_selected(draft.current, i) && !has_custom;
        let start = lines.len();
        let style = row_style(active, t);
        lines.push(
            Line::from(vec![
                Span::styled(
                    if active { " ▎ " } else { "   " },
                    Style::default().fg(t.text),
                ),
                Span::styled(
                    format!("{} ", marker(on)),
                    Style::default().fg(if on { t.accent_secondary } else { t.text_muted }),
                ),
                Span::styled(
                    opt.label.clone(),
                    Style::default().fg(t.text).add_modifier(if active || on {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
            ])
            .style(style),
        );
        if !opt.description.trim().is_empty() {
            for chunk in wrap_plain(opt.description.trim(), width.saturating_sub(8)) {
                lines.push(
                    Line::from(Span::styled(
                        format!("       {chunk}"),
                        Style::default().fg(t.text_muted),
                    ))
                    .style(style),
                );
            }
        }
        row_spans.push((start, lines.len() - start));
    }

    // "Other…" free-text row.
    let other_row = draft.other_row();
    let other_active = draft.cursor == other_row;
    let other_label = if q.options.is_empty() {
        "Answer"
    } else {
        "Other"
    };
    let other_text = if draft.editing {
        format!("{other_label}: {custom}▏")
    } else if has_custom {
        format!("{other_label}: {custom}")
    } else {
        format!("{other_label}…")
    };
    let start = lines.len();
    lines.push(
        Line::from(vec![
            Span::styled(
                if other_active { " ▎ " } else { "   " },
                Style::default().fg(t.text),
            ),
            Span::styled(
                format!("{} ", marker(has_custom)),
                Style::default().fg(if has_custom {
                    t.accent_secondary
                } else {
                    t.text_muted
                }),
            ),
            Span::styled(
                truncate(&other_text, width.saturating_sub(8)),
                Style::default().fg(if draft.editing || has_custom {
                    t.text
                } else {
                    t.text_muted
                }),
            ),
        ])
        .style(row_style(other_active, t)),
    );
    row_spans.push((start, 1));
    lines.push(Line::from(""));

    // Submit row.
    let submit_active = draft.cursor == draft.submit_row();
    let start = lines.len();
    lines.push(
        Line::from(vec![
            Span::styled(
                if submit_active { " ▎ " } else { "   " },
                Style::default().fg(t.text),
            ),
            Span::styled(
                "→ Submit answers",
                Style::default()
                    .fg(if submit_active { t.text } else { t.text_muted })
                    .add_modifier(Modifier::BOLD),
            ),
        ])
        .style(row_style(submit_active, t)),
    );
    row_spans.push((start, 1));

    // Size the dialog to its content (tabs + body + hint + borders).
    let tallest = draft
        .questions
        .iter()
        .map(|q| question_body_height(q, width))
        .max()
        .unwrap_or(0)
        .max(lines.len());
    let popup_h = (tallest.min(u16::MAX as usize) as u16)
        .saturating_add(6)
        .clamp(12, 34);
    let popup = centered_rect(86, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let title = if draft.questions.len() > 1 {
        format!(
            " Question {} of {} ",
            draft.current + 1,
            draft.questions.len()
        )
    } else {
        " Question ".to_owned()
    };
    let block = modal_block(&title, t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let mut hits: Vec<(Rect, PromptModalHit)> = Vec::new();

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .split(inner);
    let (tabs_area, body_area, hint_area) = (layout[0], layout[1], layout[2]);

    // Tabs: one chip per question (header, ✓ when answered).
    let mut tab_spans = vec![Span::raw("  ")];
    let mut x = tabs_area.x.saturating_add(2);
    let tabs_max_x = tabs_area.x.saturating_add(tabs_area.width);
    for (i, q) in draft.questions.iter().enumerate() {
        let name = if q.header.trim().is_empty() {
            format!("Q{}", i + 1)
        } else {
            truncate(q.header.trim(), 24)
        };
        let mark = if draft.answer_for(i).is_some() {
            "✓ "
        } else {
            ""
        };
        let chip = format!(" {mark}{name} ");
        let w = UnicodeWidthStr::width(chip.as_str()) as u16;
        let style = if i == draft.current {
            Style::default()
                .fg(t.bg)
                .bg(t.accent_secondary)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.text_muted).bg(t.surface_active)
        };
        let visible_w = w.min(tabs_max_x.saturating_sub(x));
        if visible_w > 0 {
            hits.push((
                Rect {
                    x,
                    y: tabs_area.y,
                    width: visible_w,
                    height: 1,
                },
                PromptModalHit::QuestionTab(i),
            ));
        }
        tab_spans.push(Span::styled(chip, style));
        tab_spans.push(Span::raw(" "));
        x = x.saturating_add(w + 1);
    }
    frame.render_widget(Paragraph::new(Line::from(tab_spans)), tabs_area);

    // Scroll so the cursor row stays visible.
    let body_h = body_area.height as usize;
    let cursor_end = row_spans.get(draft.cursor).map_or(0, |(s, n)| s + n);
    let offset = cursor_end.saturating_sub(body_h);
    for (row_idx, (s, n)) in row_spans.iter().enumerate() {
        for line in *s..s + n {
            if line < offset || line >= offset + body_h {
                continue;
            }
            hits.push((
                Rect {
                    x: body_area.x,
                    y: body_area.y.saturating_add((line - offset) as u16),
                    width: body_area.width,
                    height: 1,
                },
                PromptModalHit::QuestionRow(row_idx),
            ));
        }
    }
    let visible: Vec<Line<'static>> = lines.into_iter().skip(offset).take(body_h).collect();
    frame.render_widget(Paragraph::new(visible), body_area);

    let hint = if let Some(err) = &draft.error {
        Line::from(Span::styled(
            format!("  {err}"),
            Style::default().fg(t.danger).add_modifier(Modifier::BOLD),
        ))
    } else if draft.editing {
        hint_line("Type answer · Enter done · Esc stop typing", t)
    } else {
        let switch = if draft.questions.len() > 1 {
            " · Tab/←→ question"
        } else {
            ""
        };
        let pick = if q.multi_select {
            "Space/Enter toggle"
        } else {
            "Enter select"
        };
        hint_line(
            &format!("↑↓ move · {pick}{switch} · Esc later (stays pending)"),
            t,
        )
    };
    frame.render_widget(Paragraph::new(vec![Line::from(""), hint]), hint_area);
    *state.last_prompt_modal_hits.borrow_mut() = hits;
}

/// `ExitPlanMode` plan review card: scrollable markdown plan plus the three actions.
pub(super) fn draw_plan_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    draft: &PlanDraft,
) {
    let t = &state.theme;
    let popup_w = 100u16.min(area.width.saturating_sub(2).max(1));
    let md_w = (popup_w.saturating_sub(5) as usize).max(10);
    let lines = wrap_lines(render_markdown_with_width(&draft.plan, t, Some(md_w)), md_w);
    // Plan + divider + 3 action rows + hint + borders.
    let popup_h = (lines.len().min(u16::MAX as usize) as u16)
        .saturating_add(7)
        .clamp(14, 44);
    let popup = centered_rect(100, popup_h, area);
    state.last_floating_modal_rect.set(popup);
    frame.render_widget(Clear, popup);
    let block = modal_block(" Plan review ", t);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let mut hits: Vec<(Rect, PromptModalHit)> = Vec::new();

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(inner);
    let (plan_area, divider_area, actions_area, hint_area) =
        (layout[0], layout[1], layout[2], layout[3]);

    // Plan markdown (scrollable).
    let body = Rect {
        x: plan_area.x.saturating_add(2),
        width: plan_area.width.saturating_sub(3),
        ..plan_area
    };
    let total = lines.len();
    let max_scroll = total
        .saturating_sub(body.height as usize)
        .min(u16::MAX as usize) as u16;
    state.last_plan_max_scroll.set(max_scroll);
    let scroll = draft.scroll.min(max_scroll);
    let visible: Vec<Line<'static>> = lines
        .into_iter()
        .skip(scroll as usize)
        .take(body.height as usize)
        .collect();
    frame.render_widget(Paragraph::new(visible), body);

    let scroll_info = if max_scroll > 0 {
        format!(
            " {}–{} of {} ",
            scroll as usize + 1,
            (scroll as usize + body.height as usize).min(total),
            total
        )
    } else {
        String::new()
    };
    let rule_w = (divider_area.width as usize)
        .saturating_sub(2 + UnicodeWidthStr::width(scroll_info.as_str()));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                format!(" {}", "─".repeat(rule_w)),
                Style::default().fg(t.border),
            ),
            Span::styled(scroll_info, Style::default().fg(t.text_muted)),
        ])),
        divider_area,
    );

    if let Some(feedback) = &draft.feedback {
        let lines = vec![
            Line::from(Span::styled(
                "  Keep planning: tell the engine what to change",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )),
            Line::from(vec![
                Span::styled(" ▎ ", Style::default().fg(t.accent_secondary)),
                Span::styled(format!("{feedback}▏"), Style::default().fg(t.text)),
            ])
            .style(Style::default().bg(t.surface_active)),
            Line::from(""),
        ];
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }),
            actions_area,
        );
        frame.render_widget(
            Paragraph::new(hint_line(
                "Enter send feedback (empty = just keep planning) · Esc back",
                t,
            )),
            hint_area,
        );
    } else {
        let row_w = actions_area.width as usize;
        let mut lines = Vec::with_capacity(PLAN_ACTIONS.len());
        for (i, action) in PLAN_ACTIONS.iter().enumerate() {
            let active = i == draft.selected;
            let bg = if active {
                t.surface_active
            } else {
                t.surface_elevated
            };
            let label = action.label();
            let key = action.key().to_string();
            let gap = row_w
                .saturating_sub(3 + UnicodeWidthStr::width(label) + key.len() + 2)
                .max(1);
            lines.push(
                Line::from(vec![
                    Span::styled(
                        if active { " ▎ " } else { "   " },
                        Style::default().fg(t.text).bg(bg),
                    ),
                    Span::styled(
                        label,
                        Style::default().fg(t.text).bg(bg).add_modifier(if active {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                    ),
                    Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                    Span::styled(key, Style::default().fg(t.text_muted).bg(bg)),
                    Span::styled("  ", Style::default().bg(bg)),
                ])
                .style(Style::default().bg(bg)),
            );
            if (i as u16) < actions_area.height {
                hits.push((
                    Rect {
                        x: actions_area.x,
                        y: actions_area.y.saturating_add(i as u16),
                        width: actions_area.width,
                        height: 1,
                    },
                    PromptModalHit::PlanAction(*action),
                ));
            }
        }
        frame.render_widget(Paragraph::new(lines), actions_area);
        frame.render_widget(
            Paragraph::new(hint_line(
                "↑↓ scroll · ←→ choose · Enter confirm · a / y / n · Esc later (stays pending)",
                t,
            )),
            hint_area,
        );
    }
    *state.last_prompt_modal_hits.borrow_mut() = hits;
}

/// Body line count of a question at `width` (keeps the dialog height stable across tabs).
fn question_body_height(q: &hespa_proto::prompts::QuestionSpec, width: usize) -> usize {
    let text = wrap_plain(&q.question, width.saturating_sub(3)).len();
    let options: usize = q
        .options
        .iter()
        .map(|o| {
            1 + if o.description.trim().is_empty() {
                0
            } else {
                wrap_plain(o.description.trim(), width.saturating_sub(8)).len()
            }
        })
        .sum();
    // question + mode hint + blank + options + Other + blank + Submit
    text + 2 + options + 3
}

/// Greedy word wrap of plain text to `width` display columns (at least 1 line).
fn wrap_plain(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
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
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}
