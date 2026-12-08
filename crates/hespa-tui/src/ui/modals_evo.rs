//! Full-Canvas Hespa Evolution (Scientific Recursive Self-Improvement) workspace view.
//!
//! Renders Layer A (ACE / GEPA / Memento-Skills: Skills & Context candidates + Friction Traces)
//! and Layer B (DGM / HGM / SICA: Code Archive campaigns & Pareto/CMP-scored variants)
//! in Hespa's borderless Linear/Vercel Neutral aesthetic.

use hespa_proto::{
    EvolutionArtifactKind, EvolutionCampaign, EvolutionCandidate, EvolutionCandidateStatus,
    EvolutionVariant, EvolutionVariantStatus, FrictionEpisode, ParetoStatus,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::widgets::{draw_hairline_h, draw_hairline_v, fill_surface};
use super::{bot_name_for, modal_field, modal_hint, truncate};
use crate::app::{AppState, EvolutionArchiveRow, EvolutionTab, Modal};
use crate::theme::Theme;

/// Renders `Modal::Evolution` as a Full-Canvas Workspace View.
pub(super) fn draw_evolution_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Modal::Evolution {
        tab,
        selected,
        creating,
        name,
        objective,
        eval_cmd,
        protected_paths,
        focus,
    } = &state.modal
    else {
        return;
    };

    let t = &state.theme;
    state.last_evolution_tab_hits.borrow_mut().clear();
    state.last_evolution_row_hits.borrow_mut().clear();
    fill_surface(frame, area, t.bg);
    if area.width < 20 || area.height < 8 {
        return;
    }

    let inner = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    };

    let form_h = if *creating { 7 } else { 0 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),      // Tab bar + summary metrics + hairline
            Constraint::Length(form_h), // Optional inline New Campaign form
            Constraint::Min(4),         // Main list + detail inspector
            Constraint::Length(1),      // Footer keybinding hint
        ])
        .split(inner);

    draw_header_and_tabs(frame, chunks[0], state, *tab);

    if *creating {
        draw_new_campaign_form(
            frame,
            chunks[1],
            name,
            objective,
            eval_cmd,
            protected_paths,
            *focus,
            t,
        );
    }

    match tab {
        EvolutionTab::Skills => draw_skills_tab(frame, chunks[2], state, *selected),
        EvolutionTab::Archive => draw_archive_tab(frame, chunks[2], state, *selected),
        EvolutionTab::Friction => draw_friction_tab(frame, chunks[2], state, *selected),
    }

    let hint = if *creating {
        "Tab next field   Enter create campaign   Esc cancel form"
    } else {
        match tab {
            EvolutionTab::Skills => {
                "1-3 tabs  m mine  e evolve  a promote  x reject  r rollback  c auto-confirm  n new  Esc"
            }
            EvolutionTab::Archive => {
                "1-3 tabs  ↑/↓  n new  s step gen  d discard/del  c auto-confirm  m mine  e evolve  Esc"
            }
            EvolutionTab::Friction => {
                "1-3 tabs  ↑/↓  m mine traces  e evolve bot  c auto-confirm  n new  Esc close"
            }
        }
    };
    frame.render_widget(
        Paragraph::new(modal_hint(hint, t)).style(Style::default().bg(t.bg)),
        chunks[3],
    );
}

fn draw_header_and_tabs(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    active_tab: EvolutionTab,
) {
    let t = &state.theme;
    let s = &state.evolution_summary;

    // Row 0: Clickable tabs
    let mut tab_spans = vec![Span::raw(" ")];
    let mut hits: Vec<(Rect, EvolutionTab)> = Vec::new();
    let mut x = area.x.saturating_add(1);
    for &tab in EvolutionTab::ALL {
        let is_active = tab == active_tab;
        let label = format!(" {} ", tab.label());
        let w = UnicodeWidthStr::width(label.as_str()) as u16;
        let style = if is_active {
            Style::default()
                .fg(t.text)
                .bg(t.surface_active)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.text_muted)
        };
        hits.push((
            Rect {
                x,
                y: area.y,
                width: w,
                height: 1,
            },
            tab,
        ));
        x = x.saturating_add(w).saturating_add(1);
        tab_spans.push(Span::styled(label, style));
        tab_spans.push(Span::raw(" "));
    }
    *state.last_evolution_tab_hits.borrow_mut() = hits;
    tab_spans.push(Span::styled("│ ", Style::default().fg(t.border)));
    tab_spans.push(Span::styled(
        if state.auto_confirm_evolution {
            " Auto-confirm: ON "
        } else {
            " Auto-confirm: OFF "
        },
        Style::default()
            .fg(if state.auto_confirm_evolution {
                t.success
            } else {
                t.text_muted
            })
            .bg(t.surface_elevated)
            .add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(
        Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(t.bg)),
        Rect { height: 1, ..area },
    );

    // Row 1: Compact telemetry summary strip
    let summary_line = Line::from(vec![
        Span::styled("  Layer A  ", Style::default().fg(t.text_muted)),
        Span::styled(
            format!("{} open friction", s.open_episodes),
            Style::default().fg(if s.open_episodes > 0 {
                t.warning
            } else {
                t.text_muted
            }),
        ),
        Span::styled("  ·  ", Style::default().fg(t.border_focus)),
        Span::styled(
            format!("{} pending", s.pending_candidates),
            Style::default().fg(if s.pending_candidates > 0 {
                t.accent_secondary
            } else {
                t.text_muted
            }),
        ),
        Span::styled("  ·  ", Style::default().fg(t.border_focus)),
        Span::styled(
            format!("{} active skills", s.active_skills),
            Style::default().fg(t.success),
        ),
        Span::styled("    │    Layer B  ", Style::default().fg(t.text_muted)),
        Span::styled(
            format!("{} campaigns", s.campaigns_count),
            Style::default().fg(t.text),
        ),
        Span::styled("  ·  ", Style::default().fg(t.border_focus)),
        Span::styled(
            format!("{} passed", s.passed_variants),
            Style::default().fg(t.text_muted),
        ),
        Span::styled("  ·  ", Style::default().fg(t.border_focus)),
        Span::styled(
            format!("{} frontier", s.frontier_variants),
            Style::default().fg(if s.frontier_variants > 0 {
                t.success
            } else {
                t.text_muted
            }),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(summary_line).style(Style::default().bg(t.bg)),
        Rect {
            y: area.y.saturating_add(1),
            height: 1,
            ..area
        },
    );

    // Row 2: Hairline
    draw_hairline_h(
        frame,
        Rect {
            y: area.y.saturating_add(2),
            height: 1,
            ..area
        },
        t.border,
        t.bg,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_new_campaign_form(
    frame: &mut Frame<'_>,
    area: Rect,
    name: &str,
    objective: &str,
    eval_cmd: &str,
    protected_paths: &str,
    focus: usize,
    t: &Theme,
) {
    fill_surface(frame, area, t.surface_elevated);
    let lines = vec![
        Line::from(Span::styled(
            "  NEW LAYER-B CODE EVOLUTION CAMPAIGN (DGM / HGM)",
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        )),
        modal_field("Name", name, focus == 0, t),
        modal_field("Objective", objective, focus == 1, t),
        modal_field("Eval cmd", eval_cmd, focus == 2, t),
        modal_field("Protected", protected_paths, focus == 3, t),
        Line::from(Span::styled(
            "  Protected paths (comma-separated prefixes, e.g. tests/,benches/) reject reward hacks.",
            Style::default().fg(t.text_muted),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.surface_elevated)),
        Rect {
            height: area.height.saturating_sub(1),
            ..area
        },
    );
    draw_hairline_h(
        frame,
        Rect {
            y: area.y.saturating_add(area.height.saturating_sub(1)),
            height: 1,
            ..area
        },
        t.border,
        t.bg,
    );
}

fn draw_skills_tab(frame: &mut Frame<'_>, area: Rect, state: &AppState, selected: usize) {
    let t = &state.theme;
    if state.evolution_candidates.is_empty() {
        let empty = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No Layer-A skill or context candidates yet.",
                Style::default().fg(t.text),
            )),
            Line::from(Span::styled(
                "  Press `m` to mine execution friction traces (0 tokens), then `e` to evolve the active bot.",
                Style::default().fg(t.text_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(empty).style(Style::default().bg(t.bg)), area);
        return;
    }

    let sel_idx = selected.min(state.evolution_candidates.len().saturating_sub(1));
    let (list_area, detail_area) = split_list_and_detail(frame, area, t);

    let view_h = usize::from(list_area.height).max(1);
    let scroll_top = if sel_idx >= view_h {
        sel_idx + 1 - view_h
    } else {
        0
    };

    let mut row_hits: Vec<(Rect, usize)> = Vec::new();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let title_cap = usize::from(list_area.width)
        .saturating_sub(36)
        .clamp(12, 34);

    for (idx, cand) in state
        .evolution_candidates
        .iter()
        .enumerate()
        .skip(scroll_top)
        .take(view_h)
    {
        let is_sel = idx == sel_idx;
        let bg = if is_sel { t.surface_active } else { t.bg };
        let y = list_area.y.saturating_add((idx - scroll_top) as u16);
        row_hits.push((
            Rect {
                x: list_area.x,
                y,
                width: list_area.width,
                height: 1,
            },
            idx,
        ));

        let (pareto_lbl, pareto_col) = pareto_badge(cand.pareto_status, t);
        let (st_lbl, st_col) = candidate_status_badge(cand.status, t);
        let kind_lbl = artifact_short_label(cand.artifact_kind);
        let clean_str = if cand.uses > 0 {
            format!(
                "{:.0}%·{}u",
                (f64::from(cand.clean_turns) / f64::from(cand.uses)) * 100.0,
                cand.uses
            )
        } else {
            "new".to_owned()
        };

        lines.push(
            Line::from(vec![
                Span::styled(
                    if is_sel { "▎ " } else { "  " },
                    Style::default().fg(t.text).bg(bg),
                ),
                Span::styled(
                    format!("{:<6} ", kind_lbl),
                    Style::default().fg(t.accent_secondary).bg(bg),
                ),
                Span::styled(
                    format!("{:<9} ", st_lbl),
                    Style::default().fg(st_col).bg(bg),
                ),
                Span::styled(
                    format!("{:<9} ", pareto_lbl),
                    Style::default()
                        .fg(pareto_col)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<title_cap$} ", truncate(&cand.title, title_cap)),
                    Style::default()
                        .fg(if is_sel { t.text } else { t.text_muted })
                        .bg(bg)
                        .add_modifier(if is_sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(clean_str, Style::default().fg(t.text_muted).bg(bg)),
            ])
            .style(Style::default().bg(bg)),
        );
    }
    *state.last_evolution_row_hits.borrow_mut() = row_hits;
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.bg)),
        list_area,
    );

    if let (Some(d_area), Some(cand)) = (detail_area, state.evolution_candidates.get(sel_idx)) {
        draw_candidate_detail(frame, d_area, state, cand);
    }
}

fn draw_candidate_detail(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    cand: &EvolutionCandidate,
) {
    let t = &state.theme;
    let (pareto_lbl, pareto_col) = pareto_badge(cand.pareto_status, t);
    let (st_lbl, st_col) = candidate_status_badge(cand.status, t);
    let bot = bot_name_for(state, cand.bot_id);
    let clean_pct = if cand.uses > 0 {
        format!(
            "{:.0}% clean ({}/{} turns, avg {:.2} retries)",
            (f64::from(cand.clean_turns) / f64::from(cand.uses)) * 100.0,
            cand.clean_turns,
            cand.uses,
            cand.avg_retries
        )
    } else {
        "unmeasured (0 uses yet)".to_owned()
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {}", cand.title),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  @{bot}"), Style::default().fg(t.text_muted)),
        ]),
        Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!(" {} ", cand.artifact_kind.as_str()),
                Style::default().fg(t.accent_secondary).bg(t.surface),
            ),
            Span::raw(" "),
            Span::styled(
                format!(" {st_lbl} "),
                Style::default().fg(st_col).bg(t.surface),
            ),
            Span::raw(" "),
            Span::styled(
                format!(" {pareto_lbl} "),
                Style::default()
                    .fg(pareto_col)
                    .bg(t.surface_elevated)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " Telemetry: ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(clean_pct, Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(
                " Provenance: ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(cand.evidence_summary.clone(), Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(
                " Hypothesis: ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(cand.hypothesis.clone(), Style::default().fg(t.text)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            " ARTIFACT CONTENT",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    for content_line in cand.content.lines().take(12) {
        lines.push(Line::from(Span::styled(
            format!(" {content_line}"),
            Style::default().fg(t.text),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .style(Style::default().bg(t.bg)),
        area,
    );
}

fn draw_archive_tab(frame: &mut Frame<'_>, area: Rect, state: &AppState, selected: usize) {
    let t = &state.theme;
    let rows = state.evolution_archive_rows();
    if rows.is_empty() {
        let empty = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No Layer-B code evolution campaigns yet.",
                Style::default().fg(t.text),
            )),
            Line::from(Span::styled(
                "  Press `n` to create a DGM/HGM campaign with an external eval command & protected paths.",
                Style::default().fg(t.text_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(empty).style(Style::default().bg(t.bg)), area);
        return;
    }

    let sel_idx = selected.min(rows.len().saturating_sub(1));
    let (list_area, detail_area) = split_list_and_detail(frame, area, t);

    let view_h = usize::from(list_area.height).max(1);
    let scroll_top = if sel_idx >= view_h {
        sel_idx + 1 - view_h
    } else {
        0
    };

    let mut row_hits: Vec<(Rect, usize)> = Vec::new();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let name_cap = usize::from(list_area.width)
        .saturating_sub(26)
        .clamp(12, 34);

    for (idx, row) in rows.iter().enumerate().skip(scroll_top).take(view_h) {
        let is_sel = idx == sel_idx;
        let bg = if is_sel { t.surface_active } else { t.bg };
        let y = list_area.y.saturating_add((idx - scroll_top) as u16);
        row_hits.push((
            Rect {
                x: list_area.x,
                y,
                width: list_area.width,
                height: 1,
            },
            idx,
        ));

        match row {
            EvolutionArchiveRow::Campaign(cid) => {
                if let Some(camp) = state.evolution_campaigns.iter().find(|c| c.id == *cid) {
                    lines.push(
                        Line::from(vec![
                            Span::styled(
                                if is_sel { "▎ " } else { "  " },
                                Style::default().fg(t.text).bg(bg),
                            ),
                            Span::styled(
                                "◆ ",
                                Style::default()
                                    .fg(t.accent)
                                    .bg(bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("{:<name_cap$} ", truncate(&camp.name, name_cap)),
                                Style::default()
                                    .fg(t.text)
                                    .bg(bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!(
                                    "gen {}/{} ",
                                    camp.current_generation, camp.max_generations
                                ),
                                Style::default().fg(t.accent_secondary).bg(bg),
                            ),
                            Span::styled(
                                format!("[{}]", camp.status.as_str()),
                                Style::default().fg(t.text_muted).bg(bg),
                            ),
                        ])
                        .style(Style::default().bg(bg)),
                    );
                }
            }
            EvolutionArchiveRow::Variant { variant_id, .. } => {
                if let Some(var) = state
                    .evolution_variants
                    .iter()
                    .find(|v| v.id == *variant_id)
                {
                    let (st_lbl, st_col) = variant_status_badge(var.status, t);
                    let mut spans = vec![
                        Span::styled(
                            if is_sel { "▎   └ " } else { "    └ " },
                            Style::default().fg(t.border_focus).bg(bg),
                        ),
                        Span::styled(
                            format!("g{} ", var.generation),
                            Style::default().fg(t.text_muted).bg(bg),
                        ),
                        Span::styled(
                            format!("{st_lbl} "),
                            Style::default()
                                .fg(st_col)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("CMP {:.2} ", var.cmp_score),
                            Style::default().fg(t.accent_secondary).bg(bg),
                        ),
                        Span::styled(
                            format!("s={:.2} ", var.score),
                            Style::default().fg(t.text).bg(bg),
                        ),
                    ];
                    if var.pareto_frontier {
                        spans.push(Span::styled(
                            "FRONTIER ",
                            Style::default()
                                .fg(t.success)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    spans.push(Span::styled(
                        truncate(&var.branch_name, 22),
                        Style::default().fg(t.text_muted).bg(bg),
                    ));
                    lines.push(Line::from(spans).style(Style::default().bg(bg)));
                }
            }
        }
    }
    *state.last_evolution_row_hits.borrow_mut() = row_hits;
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.bg)),
        list_area,
    );

    if let (Some(d_area), Some(sel_row)) = (detail_area, rows.get(sel_idx)) {
        match sel_row {
            EvolutionArchiveRow::Campaign(cid) => {
                if let Some(camp) = state.evolution_campaigns.iter().find(|c| c.id == *cid) {
                    draw_campaign_detail(frame, d_area, state, camp);
                }
            }
            EvolutionArchiveRow::Variant { variant_id, .. } => {
                if let Some(var) = state
                    .evolution_variants
                    .iter()
                    .find(|v| v.id == *variant_id)
                {
                    draw_variant_detail(frame, d_area, var, t);
                }
            }
        }
    }
}

fn draw_campaign_detail(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    camp: &EvolutionCampaign,
) {
    let t = &state.theme;
    let bot = bot_name_for(state, camp.bot_id);
    let protected = if camp.protected_paths.is_empty() {
        "(none)".to_owned()
    } else {
        camp.protected_paths.join(", ")
    };
    let var_count = state
        .evolution_variants
        .iter()
        .filter(|v| v.campaign_id == camp.id)
        .count();
    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {}", camp.name),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  @{bot}"), Style::default().fg(t.text_muted)),
        ]),
        Line::from(vec![Span::styled(
            format!(
                " Generation {}/{}  ·  status: {}  ·  {} variants",
                camp.current_generation,
                camp.max_generations,
                camp.status.as_str(),
                var_count
            ),
            Style::default().fg(t.accent_secondary),
        )]),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " Objective: ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(camp.objective.clone(), Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(
                " Eval cmd:  ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(camp.eval_cmd.clone(), Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(
                " Repo:      ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(camp.repo_path.clone(), Style::default().fg(t.text_muted)),
        ]),
        Line::from(vec![
            Span::styled(
                " Protected: ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(protected, Style::default().fg(t.warning)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            " Press `s` to run one HGM generation step or `d` to delete this campaign.",
            Style::default().fg(t.text_muted),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .style(Style::default().bg(t.bg)),
        area,
    );
}

fn draw_variant_detail(frame: &mut Frame<'_>, area: Rect, var: &EvolutionVariant, t: &Theme) {
    let (st_lbl, st_col) = variant_status_badge(var.status, t);
    let sha = var.commit_sha.as_deref().unwrap_or("-");
    let mut header_badges = vec![
        Span::raw(" "),
        Span::styled(
            format!(" {st_lbl} "),
            Style::default()
                .fg(st_col)
                .bg(t.surface_elevated)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!(" HGM CMP {:.3} ", var.cmp_score),
            Style::default()
                .fg(t.accent_secondary)
                .bg(t.surface)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!(" score {:.3} ", var.score),
            Style::default().fg(t.text).bg(t.surface),
        ),
        Span::raw(" "),
        Span::styled(
            format!(" {}ms ", var.duration_ms),
            Style::default().fg(t.text_muted).bg(t.surface),
        ),
    ];
    if var.pareto_frontier {
        header_badges.push(Span::raw(" "));
        header_badges.push(Span::styled(
            " FRONTIER ",
            Style::default()
                .fg(t.success)
                .bg(t.surface_elevated)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {} ", var.branch_name),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("gen {} · {sha}", var.generation),
                Style::default().fg(t.text_muted),
            ),
        ]),
        Line::from(header_badges),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " Hypothesis: ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(var.hypothesis.clone(), Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(
                " Diff:       ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(var.diff_summary.clone(), Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(
                " Worktree:   ",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(var.worktree_path.clone(), Style::default().fg(t.text_muted)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            " EVAL OUTPUT",
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(" {}", var.eval_output),
            Style::default().fg(if var.eval_passed { t.success } else { t.danger }),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .style(Style::default().bg(t.bg)),
        area,
    );
}

fn draw_friction_tab(frame: &mut Frame<'_>, area: Rect, state: &AppState, selected: usize) {
    let t = &state.theme;
    if state.evolution_episodes.is_empty() {
        let empty = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No execution friction traces mined yet.",
                Style::default().fg(t.text),
            )),
            Line::from(Span::styled(
                "  Press `m` to deterministically scan session traces in SQLite (0 LLM tokens).",
                Style::default().fg(t.text_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(empty).style(Style::default().bg(t.bg)), area);
        return;
    }

    let sel_idx = selected.min(state.evolution_episodes.len().saturating_sub(1));
    let (list_area, detail_area) = split_list_and_detail(frame, area, t);

    let view_h = usize::from(list_area.height).max(1);
    let scroll_top = if sel_idx >= view_h {
        sel_idx + 1 - view_h
    } else {
        0
    };

    let mut row_hits: Vec<(Rect, usize)> = Vec::new();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let sum_cap = usize::from(list_area.width)
        .saturating_sub(32)
        .clamp(12, 42);

    for (idx, ep) in state
        .evolution_episodes
        .iter()
        .enumerate()
        .skip(scroll_top)
        .take(view_h)
    {
        let is_sel = idx == sel_idx;
        let bg = if is_sel { t.surface_active } else { t.bg };
        let y = list_area.y.saturating_add((idx - scroll_top) as u16);
        row_hits.push((
            Rect {
                x: list_area.x,
                y,
                width: list_area.width,
                height: 1,
            },
            idx,
        ));

        let (state_lbl, state_col) = if ep.consumed {
            ("consumed", t.text_muted)
        } else {
            ("open    ", t.warning)
        };
        let tool = ep.tool_name.as_deref().unwrap_or("-");
        lines.push(
            Line::from(vec![
                Span::styled(
                    if is_sel { "▎ " } else { "  " },
                    Style::default().fg(t.text).bg(bg),
                ),
                Span::styled(
                    format!("{state_lbl} "),
                    Style::default().fg(state_col).bg(bg),
                ),
                Span::styled(
                    format!("x{:<2} ", ep.occurrences),
                    Style::default()
                        .fg(t.accent_secondary)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<6} ", truncate(tool, 6)),
                    Style::default().fg(t.text_muted).bg(bg),
                ),
                Span::styled(
                    truncate(&ep.error_summary, sum_cap),
                    Style::default()
                        .fg(if is_sel { t.text } else { t.text_muted })
                        .bg(bg),
                ),
            ])
            .style(Style::default().bg(bg)),
        );
    }
    *state.last_evolution_row_hits.borrow_mut() = row_hits;
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.bg)),
        list_area,
    );

    if let (Some(d_area), Some(ep)) = (detail_area, state.evolution_episodes.get(sel_idx)) {
        draw_episode_detail(frame, d_area, state, ep);
    }
}

fn draw_episode_detail(frame: &mut Frame<'_>, area: Rect, state: &AppState, ep: &FrictionEpisode) {
    let t = &state.theme;
    let bot = bot_name_for(state, ep.bot_id);
    let tool = ep.tool_name.as_deref().unwrap_or("none");
    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {}", ep.kind.as_str()),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  @{bot}  ·  tool={tool}  ·  x{}", ep.occurrences),
                Style::default().fg(t.accent_secondary),
            ),
        ]),
        Line::from(Span::styled(
            format!(
                " Fingerprint: {}  ·  {}",
                ep.fingerprint,
                if ep.consumed {
                    "consumed by reflection"
                } else {
                    "open (ready for /evolve)"
                }
            ),
            Style::default().fg(t.text_muted),
        )),
        Line::from(""),
        Line::from(Span::styled(
            " FRICTION TRACE",
            Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(" {}", ep.error_summary),
            Style::default().fg(t.text),
        )),
        Line::from(""),
        Line::from(Span::styled(
            " OBSERVED RECOVERY",
            Style::default().fg(t.success).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(" {}", ep.recovery_summary),
            Style::default().fg(t.text),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .style(Style::default().bg(t.bg)),
        area,
    );
}

fn split_list_and_detail(frame: &mut Frame<'_>, area: Rect, t: &Theme) -> (Rect, Option<Rect>) {
    if area.width >= 82 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
            .split(area);
        draw_hairline_v(frame, cols[1].x, cols[1].y, cols[1].height, t.border, t.bg);
        let detail = Rect {
            x: cols[1].x.saturating_add(1),
            y: cols[1].y,
            width: cols[1].width.saturating_sub(1),
            height: cols[1].height,
        };
        (cols[0], Some(detail))
    } else if area.height >= 12 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(area);
        draw_hairline_h(
            frame,
            Rect {
                x: rows[1].x,
                y: rows[1].y,
                width: rows[1].width,
                height: 1,
            },
            t.border,
            t.bg,
        );
        let detail = Rect {
            x: rows[1].x,
            y: rows[1].y.saturating_add(1),
            width: rows[1].width,
            height: rows[1].height.saturating_sub(1),
        };
        (rows[0], Some(detail))
    } else {
        (area, None)
    }
}

const fn artifact_short_label(kind: EvolutionArtifactKind) -> &'static str {
    match kind {
        EvolutionArtifactKind::Skill => "skill",
        EvolutionArtifactKind::ContextDelta => "delta",
        EvolutionArtifactKind::MemoryFact => "memory",
    }
}

fn candidate_status_badge(status: EvolutionCandidateStatus, t: &Theme) -> (&'static str, Color) {
    match status {
        EvolutionCandidateStatus::Active => ("active", t.success),
        EvolutionCandidateStatus::Verified => ("verified", t.accent_secondary),
        EvolutionCandidateStatus::Candidate => ("pending", t.warning),
        EvolutionCandidateStatus::Retired => ("retired", t.text_muted),
        EvolutionCandidateStatus::Rejected => ("rejected", t.danger),
    }
}

fn pareto_badge(status: ParetoStatus, t: &Theme) -> (&'static str, Color) {
    match status {
        ParetoStatus::Frontier => ("FRONTIER", t.success),
        ParetoStatus::Dominated => ("DOMINATED", t.warning),
        ParetoStatus::Regressed => ("REGRESSED", t.danger),
        ParetoStatus::Unmeasured => ("NEW", t.text_muted),
    }
}

fn variant_status_badge(status: EvolutionVariantStatus, t: &Theme) -> (&'static str, Color) {
    match status {
        EvolutionVariantStatus::Passed => ("PASS", t.success),
        EvolutionVariantStatus::Promoted => ("PROMOTED", t.success),
        EvolutionVariantStatus::Running => ("RUNNING", t.accent_secondary),
        EvolutionVariantStatus::Pending => ("PENDING", t.text_muted),
        EvolutionVariantStatus::Failed => ("FAIL", t.danger),
        EvolutionVariantStatus::RejectedRewardHack => ("REWARD HACK", t.danger),
        EvolutionVariantStatus::Discarded => ("DISCARDED", t.text_muted),
    }
}
