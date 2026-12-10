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
        let util_color = match stats.utilization_pct {
            Some(p) if p >= stats.throttle_pct => t.danger,
            Some(p) if p >= 60.0 => t.warning,
            _ => t.success,
        };
        let mut util_spans = vec![Span::styled(
            "  Utilization   ",
            Style::default().fg(t.text_muted),
        )];
        match stats.utilization_pct {
            Some(pct) => {
                util_spans.extend(render_mini_gauge(pct / 100.0, 20, util_color, t.border));
                util_spans.push(Span::styled(
                    format!("  {pct:.0}%"),
                    Style::default().fg(util_color).add_modifier(Modifier::BOLD),
                ));
            }
            None => {
                util_spans.push(Span::styled("n/a", Style::default().fg(t.text_muted)));
            }
        }
        util_spans.push(Span::styled(
            format!("   throttle {:.0}%", stats.throttle_pct),
            Style::default().fg(t.text_muted),
        ));
        lines.push(Line::from(util_spans));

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
        Paragraph::new(modal_hint("r refresh   Esc close", t)),
        layout[1],
    );
}
