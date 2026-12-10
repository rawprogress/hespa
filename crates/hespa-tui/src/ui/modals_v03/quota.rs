use hespa_proto::{QuotaStats, QuotaStatus};

use super::*;

pub(super) fn draw_quota_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let inner = workspace_canvas_inner(frame, area, t);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    let mut lines: Vec<Line<'static>> = vec![Line::from("")];
    if let Some(stats) = &state.quota_stats {
        lines.extend(engine_quota_lines(stats, t, chrono::Utc::now().timestamp()));
        lines.push(Line::from(""));

        let mut cache_spans = vec![Span::styled(
            "  Cache Hit     ",
            Style::default().fg(t.text_muted),
        )];
        cache_spans.extend(render_mini_gauge(
            stats.cache_hit_ratio,
            14,
            t.accent_secondary,
            t.border,
        ));
        cache_spans.push(Span::styled(
            format!("  {:.1}%", stats.cache_hit_ratio * 100.0),
            Style::default()
                .fg(t.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ));
        cache_spans.push(Span::styled(
            "     Total Spend  ",
            Style::default().fg(t.text_muted),
        ));
        cache_spans.push(Span::styled(
            format!("${:.4}", stats.total_cost_usd),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::from(cache_spans));

        // 2×4 Braille Sparkline visualizing relative bot turn distribution.
        if !stats.bot_costs.is_empty() {
            let max_turns = stats
                .bot_costs
                .iter()
                .map(|r| r.turns)
                .max()
                .unwrap_or(1)
                .max(1) as f64;
            let samples: Vec<f64> = stats
                .bot_costs
                .iter()
                .map(|r| (r.turns as f64) / max_turns)
                .collect();
            let spark = render_braille_sparkline(&samples, 18, t.accent_secondary);
            let mut spark_spans = vec![Span::styled(
                "  Activity      ",
                Style::default().fg(t.text_muted),
            )];
            spark_spans.extend(spark.spans);
            lines.push(Line::from(spark_spans));
        }

        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(
                "  {:<16} {:>6} {:>9} {:>9} {:>10} {:>10}",
                "Bot", "Turns", "Input", "Output", "Cached", "Cost"
            ),
            Style::default()
                .fg(t.text_muted)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "  ──────────────────────────────────────────────────────────────",
            Style::default().fg(t.border),
        )));

        if stats.bot_costs.is_empty() {
            lines.push(Line::from(Span::styled(
                "  No recorded turns yet.",
                Style::default().fg(t.text_muted),
            )));
        } else {
            for row in &stats.bot_costs {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {:<16}", truncate(&row.bot_name, 16)),
                        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            " {:>6} {:>9} {:>9} {:>10} ",
                            row.turns,
                            format_compact_tokens(row.input_tokens),
                            format_compact_tokens(row.output_tokens),
                            format_compact_tokens(row.cache_read_tokens),
                        ),
                        Style::default().fg(t.text_muted),
                    ),
                    Span::styled(
                        format!("${:>9.4}", row.cost_usd),
                        Style::default().fg(t.accent_secondary),
                    ),
                ]));
            }
        }
    } else {
        lines.push(Line::from(Span::styled(
            "  Loading quota stats…",
            Style::default().fg(t.text_muted),
        )));
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(t.bg)),
        layout[0],
    );
    frame.render_widget(
        Paragraph::new(modal_hint("r refresh engine limits   Esc close", t)),
        layout[1],
    );
}

/// One block per engine: title with status, then a bar per usage-limit window with its
/// reset time in local time. Engines without an official surface say so.
pub(crate) fn engine_quota_lines(
    stats: &QuotaStats,
    t: &crate::theme::Theme,
    now: i64,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(vec![
        Span::styled(
            "  Engine limits",
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("   throttle {:.0}%", stats.throttle_pct),
            Style::default().fg(t.text_muted),
        ),
    ])];
    if stats.engines.is_empty() {
        // Older daemon: only the last reported utilization is known.
        let text = stats
            .utilization_pct
            .map_or_else(|| "n/a".to_owned(), |p| format!("{p:.0}% (last report)"));
        lines.push(Line::from(Span::styled(
            format!("  Utilization   {text}"),
            Style::default().fg(t.text_muted),
        )));
        return lines;
    }
    for engine in &stats.engines {
        let mut title = engine.engine.display_name().to_owned();
        if let Some(account) = &engine.account {
            title.push_str(&format!(" ({account})"));
        }
        let (status_text, status_color) = if !engine.reported {
            ("not reported by this engine".to_owned(), t.text_muted)
        } else {
            match engine.status {
                QuotaStatus::Ok => ("ok".to_owned(), t.success),
                QuotaStatus::Near => ("near limit".to_owned(), t.warning),
                QuotaStatus::Limited => ("limited".to_owned(), t.danger),
                QuotaStatus::Unknown => ("unknown".to_owned(), t.text_muted),
            }
        };
        let mut spans = vec![
            Span::styled(
                format!("  {:<26}", truncate(&title, 26)),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(status_text, Style::default().fg(status_color)),
        ];
        if let Some(observed) = engine.observed_at {
            spans.push(Span::styled(
                format!(
                    " · observed {}{}",
                    quota_age(now.saturating_sub(observed)),
                    if engine.stale { " (stale)" } else { "" }
                ),
                Style::default().fg(if engine.stale {
                    t.warning
                } else {
                    t.text_muted
                }),
            ));
        }
        lines.push(Line::from(spans));
        if let Some(err) = &engine.error {
            lines.push(Line::from(Span::styled(
                format!("    refresh failed: {}", truncate(err, 70)),
                Style::default().fg(t.danger),
            )));
        }
        if engine.reported && engine.windows.is_empty() && engine.error.is_none() {
            let hint = if engine.can_refresh {
                "    nothing observed yet · press r to fetch"
            } else {
                "    nothing observed yet · reported during turns"
            };
            lines.push(Line::from(Span::styled(
                hint,
                Style::default().fg(t.text_muted),
            )));
        }
        for w in &engine.windows {
            let color = if w.stale {
                t.text_muted
            } else if w.limited || w.used_pct.is_some_and(|u| u >= 100.0) {
                t.danger
            } else if w.used_pct.is_some_and(|u| u >= stats.throttle_pct) {
                t.warning
            } else {
                t.success
            };
            let mut row = vec![Span::styled(
                format!("    {:<28} ", truncate(&w.label, 28)),
                Style::default().fg(t.text_muted),
            )];
            match w.used_pct {
                Some(pct) => {
                    row.extend(render_mini_gauge(pct / 100.0, 20, color, t.border));
                    row.push(Span::styled(
                        format!(" {pct:>4.0}%"),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ));
                }
                None => row.push(Span::styled(
                    format!("{:<20}   n/a", ""),
                    Style::default().fg(t.text_muted),
                )),
            }
            let tail = if w.stale {
                "   reset since observed".to_owned()
            } else if w.limited {
                match w.resets_at {
                    Some(r) => format!("   limit reached · resets {}", local_reset_time(r, now)),
                    None => "   limit reached".to_owned(),
                }
            } else {
                w.resets_at
                    .map(|r| format!("   resets {}", local_reset_time(r, now)))
                    .unwrap_or_default()
            };
            row.push(Span::styled(tail, Style::default().fg(t.text_muted)));
            lines.push(Line::from(row));
        }
    }
    lines
}

/// `just now`, `3m ago`, `2h ago`, `4d ago`.
pub(crate) fn quota_age(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "just now".to_owned(),
        s if s < 3_600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3_600),
        s => format!("{}d ago", s / 86_400),
    }
}

/// Reset time in local time, with the weekday when it is not today.
fn local_reset_time(unix: i64, now: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_opt(unix, 0).single() else {
        return "unknown".to_owned();
    };
    let today = Local
        .timestamp_opt(now, 0)
        .single()
        .is_some_and(|n| n.date_naive() == at.date_naive());
    if today {
        at.format("%H:%M").to_string()
    } else {
        at.format("%a %H:%M").to_string()
    }
}
