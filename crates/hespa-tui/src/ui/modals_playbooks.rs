//! Ratatui renderer for the native Multi-Media AI Playbooks modal (`Modal::Playbooks`).
//! Provides full parity with the Web PWA Playbooks view: Handbook, Guides, Observations,
//! Chapter-level FTS5 Search & Grounded Consult, Multi-Media Ingest/Queue, and Direct Contribute.

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use unicode_width::UnicodeWidthStr;

use super::widgets::{draw_hairline_h, draw_hairline_v, fill_surface, render_mini_gauge};
use super::{modal_field, modal_hint, modal_selector, truncate};
use crate::app::{AppState, PlaybookModalMode, PlaybookModalTab};
use crate::markdown::render_markdown_with_width;

pub(super) fn draw_playbooks_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    tab: PlaybookModalTab,
    selected_row: usize,
    scroll: u16,
    mode: &PlaybookModalMode,
) {
    let t = &state.theme;
    state.last_playbook_rail_hits.borrow_mut().clear();
    state.last_playbook_tab_hits.borrow_mut().clear();
    fill_surface(frame, area, t.bg);
    if area.width < 16 || area.height < 8 {
        return;
    }
    let active_pb = state.active_playbook.as_deref().unwrap_or("none");
    let inner = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1),
    };

    match mode {
        PlaybookModalMode::NewPlaybook { name } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Initialize a new domain-agnostic Playbook (e.g. rust, postgres, devops):",
                    Style::default().fg(t.text_muted),
                )),
                Line::from(""),
                modal_field("Slug", name, true, t),
                Line::from(""),
                modal_hint("Enter create   Esc cancel", t),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        }
        PlaybookModalMode::SearchInput {
            query,
            consult_mode,
        } => {
            let heading = if *consult_mode {
                "  Ask Playbook (Grounded Expert Consult with Citations):"
            } else {
                "  Chapter-Level SQLite FTS5 BM25 Search:"
            };
            let label = if *consult_mode { "Question" } else { "Query" };
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(heading, Style::default().fg(t.text_muted))),
                Line::from(""),
                modal_field(label, query, true, t),
                Line::from(""),
                modal_hint("Tab toggle Search/Consult   Enter run   Esc cancel", t),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        }
        PlaybookModalMode::IngestInput {
            target,
            text_only,
            queue_only,
        } => {
            let heading = if *queue_only {
                "  Add URL or local file/folder path to batch queue.txt:"
            } else {
                "  Ingest URL (web, GitHub, RSS, PDF, YouTube/video, podcast), file/folder, or session:<uuid>:"
            };
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(heading, Style::default().fg(t.text_muted))),
                Line::from(""),
                modal_field("Source", target, true, t),
                Line::from(""),
                modal_selector(
                    "Mode",
                    if *queue_only {
                        "Add to Queue"
                    } else if *text_only {
                        "Ingest Now (text-only)"
                    } else {
                        "Ingest Now (auto media + vision)"
                    },
                    false,
                    t,
                ),
                Line::from(""),
                modal_hint(
                    "Ctrl+T toggle text-only   Tab toggle Ingest/Queue   Enter submit   Esc cancel",
                    t,
                ),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        }
        PlaybookModalMode::ContributeInput {
            title,
            tags,
            stack,
            body,
            field,
        } => {
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    "  Contribute a direct craft observation / recipe / anti-pattern:",
                    Style::default().fg(t.text_muted),
                )),
                Line::from(""),
                modal_field("Title", title, *field == 0, t),
                modal_field("Tags", tags, *field == 1, t),
                modal_field("Stack", stack, *field == 2, t),
                modal_field("Body", body, *field == 3, t),
                Line::from(""),
                modal_hint("Tab next field   Enter save   Esc cancel", t),
            ];
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        }
        PlaybookModalMode::Reader { rel_path, scroll } => {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(4),
                    Constraint::Length(1),
                ])
                .split(inner);
            let hdr = vec![
                Line::from(vec![
                    Span::styled("  ", Style::default()),
                    Span::styled(
                        format!("{active_pb} / {rel_path}"),
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(Span::styled(
                    " ".to_owned() + &"─".repeat(inner.width.saturating_sub(2) as usize),
                    Style::default().fg(t.border),
                )),
            ];
            frame.render_widget(Paragraph::new(hdr), layout[0]);

            let content = state
                .playbook_doc
                .as_ref()
                .map(|(_, _, c)| c.as_str())
                .unwrap_or("Loading document…");
            let rendered = render_markdown_with_width(content, t, Some(layout[1].width as usize));
            frame.render_widget(
                Paragraph::new(rendered)
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll, 0)),
                layout[1],
            );
            frame.render_widget(
                Paragraph::new(modal_hint(
                    "j/k or PgUp/PgDn scroll   Esc back to Playbook",
                    t,
                )),
                layout[2],
            );
            return;
        }
        PlaybookModalMode::Browse => {}
    }

    // Full-Canvas 2-Pane Split on wide terminals (Playbooks rail left + Active Tab canvas right).
    let content_area = if inner.width >= 88 {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(26), Constraint::Min(44)])
            .split(inner);
        let left_rail = Rect {
            width: split[0].width.saturating_sub(1),
            ..split[0]
        };
        fill_surface(frame, left_rail, t.surface);
        draw_hairline_v(
            frame,
            split[0].x.saturating_add(split[0].width.saturating_sub(1)),
            split[0].y,
            split[0].height,
            t.border,
            t.bg,
        );

        let mut rail_lines = vec![
            Line::from(Span::styled(
                "  PLAYBOOKS",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
        ];
        let mut rail_hits: Vec<(Rect, String)> = Vec::new();
        if state.playbooks.is_empty() {
            rail_lines.push(Line::from(Span::styled(
                "  No playbooks yet",
                Style::default().fg(t.text_muted),
            )));
            rail_lines.push(Line::from(Span::styled(
                "  Press n to create",
                Style::default().fg(t.accent_secondary),
            )));
        } else {
            for pb in &state.playbooks {
                let row_y = left_rail.y.saturating_add(rail_lines.len() as u16);
                let is_active = state.active_playbook.as_deref() == Some(pb.slug.as_str());
                let bg = if is_active {
                    t.surface_active
                } else {
                    t.surface
                };
                if row_y < left_rail.y.saturating_add(left_rail.height) {
                    rail_hits.push((
                        Rect {
                            x: left_rail.x,
                            y: row_y,
                            width: left_rail.width,
                            height: 1,
                        },
                        pb.slug.clone(),
                    ));
                }
                rail_lines.push(
                    Line::from(vec![
                        Span::styled(
                            if is_active { "▎ " } else { "  " },
                            Style::default().fg(t.text).bg(bg),
                        ),
                        Span::styled(
                            truncate(&pb.slug, 14),
                            Style::default()
                                .fg(if is_active { t.text } else { t.text_muted })
                                .bg(bg)
                                .add_modifier(if is_active {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            format!(" {}o/{}g", pb.observation_count, pb.guide_count),
                            Style::default().fg(t.text_muted).bg(bg),
                        ),
                    ])
                    .style(Style::default().bg(bg)),
                );
            }
        }
        *state.last_playbook_rail_hits.borrow_mut() = rail_hits;
        if let Some(caps) = &state.playbook_capabilities {
            rail_lines.push(Line::from(""));
            rail_lines.push(Line::from(Span::styled(
                "  ADAPTERS",
                Style::default()
                    .fg(t.text_muted)
                    .add_modifier(Modifier::BOLD),
            )));
            for (label, ok) in [
                ("yt-dlp", caps.yt_dlp),
                ("ffmpeg", caps.ffmpeg),
                ("whisper", caps.whisper_cli),
                ("pdftotext", caps.pdftotext),
            ] {
                rail_lines.push(Line::from(vec![
                    Span::styled(
                        if ok { "  ● " } else { "  ○ " },
                        Style::default().fg(if ok { t.success } else { t.text_muted }),
                    ),
                    Span::styled(label, Style::default().fg(t.text_muted)),
                ]));
            }
        }
        frame.render_widget(
            Paragraph::new(rail_lines).style(Style::default().bg(t.surface)),
            left_rail,
        );
        Rect {
            x: split[1].x.saturating_add(1),
            width: split[1].width.saturating_sub(1),
            ..split[1]
        }
    } else {
        inner
    };

    // Standard Browse layout: Tab bar + optional progress bar + content + hint bar
    let has_progress = state
        .playbook_progress
        .as_ref()
        .is_some_and(|p| p.stage != "done");

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),                                // Tabs + divider
            Constraint::Length(if has_progress { 1 } else { 0 }), // Live progress
            Constraint::Min(4),                                   // Tab body
            Constraint::Length(1),                                // Hint footer
        ])
        .split(content_area);

    // Tab bar + playbook switcher indicator (with clickable tab hit rects).
    let mut tab_spans = vec![Span::raw("  ")];
    let mut tab_hits: Vec<(Rect, PlaybookModalTab)> = Vec::new();
    let mut tab_x = layout[0].x.saturating_add(2);
    for &tb in PlaybookModalTab::ALL {
        let active = tb == tab;
        let style = if active {
            Style::default()
                .fg(t.text)
                .bg(t.surface_active)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.text_muted)
        };
        let label = format!(" {} ", tb.label());
        let w = UnicodeWidthStr::width(label.as_str()) as u16;
        tab_hits.push((
            Rect {
                x: tab_x,
                y: layout[0].y,
                width: w,
                height: 1,
            },
            tb,
        ));
        tab_x = tab_x.saturating_add(w).saturating_add(1);
        tab_spans.push(Span::styled(label, style));
        tab_spans.push(Span::raw(" "));
    }
    *state.last_playbook_tab_hits.borrow_mut() = tab_hits;
    if state.playbooks.len() > 1 {
        tab_spans.push(Span::styled(
            format!("  [{} playbooks: [/]]", state.playbooks.len()),
            Style::default().fg(t.text_muted),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(t.bg)),
        Rect {
            height: 1,
            ..layout[0]
        },
    );
    draw_hairline_h(
        frame,
        Rect {
            y: layout[0].y.saturating_add(1),
            height: 1,
            ..layout[0]
        },
        t.border,
        t.bg,
    );

    if let Some(prog) = state
        .playbook_progress
        .as_ref()
        .filter(|p| p.stage != "done")
    {
        let col = if prog.stage == "error" {
            t.danger
        } else {
            t.accent_secondary
        };
        let ratio = if prog.chapter_total == 0 {
            0.5
        } else {
            (prog.chapter_current as f64) / (prog.chapter_total as f64)
        };
        let mut p_spans = vec![Span::raw("  ")];
        p_spans.extend(render_mini_gauge(ratio, 12, col, t.border));
        p_spans.push(Span::styled(
            format!(
                "  [{} {}/{}] {}",
                prog.stage, prog.chapter_current, prog.chapter_total, prog.message
            ),
            Style::default().fg(col).add_modifier(Modifier::BOLD),
        ));
        frame.render_widget(
            Paragraph::new(Line::from(p_spans)).style(Style::default().bg(t.bg)),
            layout[1],
        );
    }

    let body_area = layout[2];
    if state.playbooks.is_empty() {
        let empty = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No AI Playbooks yet.",
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "  Press `n` to initialize your first Playbook (e.g. rust, postgres, devops).",
                Style::default().fg(t.text_muted),
            )),
            Line::from(Span::styled(
                "  Supports web articles, GitHub, RSS, PDFs, DOCX/EPUB, audio/podcasts, videos, images, codebases & Hespa sessions.",
                Style::default().fg(t.text_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(empty).wrap(Wrap { trim: false }), body_area);
    } else {
        match tab {
            PlaybookModalTab::Handbook => {
                let md = if state.playbook_handbook_md.trim().is_empty() {
                    "*No PLAYBOOK.md synthesized yet. Press `i` to ingest sources and `s` to synthesize.*"
                } else {
                    &state.playbook_handbook_md
                };
                let lines = render_markdown_with_width(md, t, Some(body_area.width as usize));
                frame.render_widget(
                    Paragraph::new(lines)
                        .wrap(Wrap { trim: false })
                        .scroll((scroll, 0)),
                    body_area,
                );
            }
            PlaybookModalTab::Guides => {
                let mut lines = Vec::new();
                if state.playbook_guides.is_empty() {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        "  No emergent guides yet. Press `s` to synthesize PLAYBOOK.md + topic guides.",
                        Style::default().fg(t.text_muted),
                    )));
                } else {
                    let sel = selected_row.min(state.playbook_guides.len() - 1);
                    let view_h = body_area.height as usize;
                    let scroll_top = if view_h > 0 && sel >= view_h {
                        sel + 1 - view_h
                    } else {
                        0
                    };
                    for (idx, g) in state
                        .playbook_guides
                        .iter()
                        .enumerate()
                        .skip(scroll_top)
                        .take(view_h)
                    {
                        let is_sel = idx == sel;
                        let bg = if is_sel { t.surface_active } else { t.bg };
                        lines.push(
                            Line::from(vec![
                                Span::styled(
                                    if is_sel { " ▎ " } else { "   " },
                                    Style::default().fg(t.text).bg(bg),
                                ),
                                Span::styled(
                                    g.title.clone(),
                                    if is_sel {
                                        Style::default()
                                            .fg(t.text)
                                            .bg(bg)
                                            .add_modifier(Modifier::BOLD)
                                    } else {
                                        Style::default().fg(t.text).bg(bg)
                                    },
                                ),
                                Span::styled(
                                    format!("   {}", g.rel_path),
                                    Style::default().fg(t.text_muted).bg(bg),
                                ),
                            ])
                            .style(Style::default().bg(bg)),
                        );
                    }
                }
                frame.render_widget(Paragraph::new(lines), body_area);
            }
            PlaybookModalTab::Observations => {
                let mut lines = Vec::new();
                if state.playbook_observations.is_empty() {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        "  No observations yet. Press `i` to ingest a URL/file/folder or `c` to contribute a note.",
                        Style::default().fg(t.text_muted),
                    )));
                } else {
                    let sel = selected_row.min(state.playbook_observations.len() - 1);
                    let view_h = body_area.height as usize;
                    let scroll_top = if view_h > 0 && sel >= view_h {
                        sel + 1 - view_h
                    } else {
                        0
                    };
                    let max_title = body_area.width.saturating_sub(36).max(20) as usize;
                    for (idx, o) in state
                        .playbook_observations
                        .iter()
                        .enumerate()
                        .skip(scroll_top)
                        .take(view_h)
                    {
                        let is_sel = idx == sel;
                        let bg = if is_sel { t.surface_active } else { t.bg };
                        lines.push(
                            Line::from(vec![
                                Span::styled(
                                    if is_sel { " ▎ " } else { "   " },
                                    Style::default().fg(t.text).bg(bg),
                                ),
                                Span::styled(
                                    format!("[{:<11}] ", o.source_kind.as_str()),
                                    Style::default().fg(t.accent_secondary).bg(bg),
                                ),
                                Span::styled(
                                    truncate(&o.title, max_title),
                                    if is_sel {
                                        Style::default()
                                            .fg(t.text)
                                            .bg(bg)
                                            .add_modifier(Modifier::BOLD)
                                    } else {
                                        Style::default().fg(t.text).bg(bg)
                                    },
                                ),
                                Span::styled(
                                    format!("  · {}", o.creator),
                                    Style::default().fg(t.text_muted).bg(bg),
                                ),
                            ])
                            .style(Style::default().bg(bg)),
                        );
                    }
                }
                frame.render_widget(Paragraph::new(lines), body_area);
            }
            PlaybookModalTab::Search => {
                let mut lines = Vec::new();
                if let Some((_, ref q, ref answer, ref cites)) = state.playbook_consult {
                    lines.push(Line::from(Span::styled(
                        format!("  Consult: {q}"),
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                    )));
                    lines.push(Line::from(""));
                    lines.extend(render_markdown_with_width(
                        answer,
                        t,
                        Some(body_area.width as usize),
                    ));
                    if !cites.is_empty() {
                        lines.push(Line::from(""));
                        let cite_list = cites
                            .iter()
                            .map(|c| c.rel_path.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        lines.push(Line::from(Span::styled(
                            format!("  Citations: {cite_list}"),
                            Style::default().fg(t.text_muted),
                        )));
                    }
                } else if !state.playbook_search_hits.is_empty() {
                    let sel = selected_row.min(state.playbook_search_hits.len() - 1);
                    for (idx, h) in state.playbook_search_hits.iter().enumerate() {
                        let is_sel = idx == sel;
                        lines.push(Line::from(vec![
                            Span::styled(
                                if is_sel { " ▸ " } else { "   " },
                                Style::default().fg(t.accent),
                            ),
                            Span::styled(
                                h.title.clone(),
                                if is_sel {
                                    Style::default().fg(t.text).add_modifier(Modifier::BOLD)
                                } else {
                                    Style::default().fg(t.text)
                                },
                            ),
                            Span::styled(
                                format!("  [{}]", h.rel_path),
                                Style::default().fg(t.text_muted),
                            ),
                        ]));
                        lines.push(Line::from(Span::styled(
                            format!(
                                "     {}",
                                truncate(&h.snippet, body_area.width.saturating_sub(8) as usize)
                            ),
                            Style::default().fg(t.text_muted),
                        )));
                    }
                } else {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        "  Press `/` for instant Chapter FTS5 BM25 search, or `?` for grounded Expert Consult.",
                        Style::default().fg(t.text_muted),
                    )));
                }
                frame.render_widget(
                    Paragraph::new(lines)
                        .wrap(Wrap { trim: false })
                        .scroll((scroll, 0)),
                    body_area,
                );
            }
            PlaybookModalTab::Ingest => {
                let mut lines = Vec::new();
                if let Some(ref caps) = state.playbook_capabilities {
                    let backend = if caps.llm_configured {
                        format!(
                            "OpenAI-compatible ({}{})",
                            caps.llm_model.as_deref().unwrap_or("model"),
                            if caps.llm_vision { ", vision" } else { "" }
                        )
                    } else {
                        "Hespa Bot fallback".to_owned()
                    };
                    lines.push(Line::from(Span::styled(
                        format!("  Dir     : {}", caps.playbooks_dir),
                        Style::default().fg(t.text_muted),
                    )));
                    lines.push(Line::from(Span::styled(
                        format!("  Backend : {backend}"),
                        Style::default().fg(t.text),
                    )));
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  Tools   : yt-dlp={}  ffmpeg={}  whisper={}  pdf={}  unzip={}",
                            yn(caps.yt_dlp),
                            yn(caps.ffmpeg),
                            yn(caps.whisper_cli),
                            yn(caps.pdftotext),
                            yn(caps.unzip)
                        ),
                        Style::default().fg(t.text_muted),
                    )));
                    lines.push(Line::from(""));
                }
                let pending: Vec<&str> = state
                    .playbook_queue_lines
                    .iter()
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .collect();
                lines.push(Line::from(Span::styled(
                    format!("  Pending Batch Queue ({}):", pending.len()),
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
                )));
                if pending.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "    (empty — press `i` to ingest immediately, `q` to add to queue, `c` to write a quick note)",
                        Style::default().fg(t.text_muted),
                    )));
                } else {
                    for item in pending {
                        lines.push(Line::from(Span::styled(
                            format!("    • {item}"),
                            Style::default().fg(t.text),
                        )));
                    }
                }
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body_area);
            }
        }
    }

    frame.render_widget(
        Paragraph::new(modal_hint(
            "1-5 tabs  [/] switch  n new  i ingest  q queue  r run-queue  s synth  / search  ? consult  c note  Esc close",
            t,
        )),
        layout[3],
    );
}

const fn yn(b: bool) -> &'static str {
    if b { "ready" } else { "opt" }
}
