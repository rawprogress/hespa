//! Reusable high-craft Ratatui custom widgets and architectural surface primitives.
//!
//! Provides borderless surface fills, hairline dividers, 8× sub-cell horizontal
//! gauges (`▏▎▍▌▋▊▉█`), 2×4 Braille sparklines, and section labels.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::theme::Theme;

const SUBCELL_BLOCKS: &[char] = &[' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

/// Fills `area` cleanly with a flat elevated background surface (borderless elevation).
pub fn fill_surface(frame: &mut Frame<'_>, area: Rect, bg: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(Block::default().style(Style::default().bg(bg)), area);
}

/// Draws a crisp 1-cell horizontal hairline (`─`) across `area` on row `area.y`.
pub fn draw_hairline_h(frame: &mut Frame<'_>, area: Rect, color: Color, bg: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let line = "─".repeat(usize::from(area.width));
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            line,
            Style::default().fg(color).bg(bg),
        ))),
        Rect { height: 1, ..area },
    );
}

/// Draws a crisp 1-cell vertical hairline (`│`) down column `x`.
pub fn draw_hairline_v(
    frame: &mut Frame<'_>,
    x: u16,
    y: u16,
    height: u16,
    color: Color,
    bg: Color,
) {
    let buf = frame.buffer_mut();
    let max_y = y
        .saturating_add(height)
        .min(buf.area().y.saturating_add(buf.area().height));
    if x >= buf.area().x.saturating_add(buf.area().width) {
        return;
    }
    for row in y..max_y {
        if let Some(cell) = buf.cell_mut((x, row)) {
            cell.set_symbol("│");
            cell.set_style(Style::default().fg(color).bg(bg));
        }
    }
}

/// Renders an 8× sub-cell resolution horizontal progress bar (`▏▎▍▌▋▊▉█` on muted track).
pub fn render_mini_gauge(
    ratio: f64,
    width: usize,
    fill_color: Color,
    track_color: Color,
) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let clamped = ratio.clamp(0.0, 1.0);
    let total_eighths = (clamped * (width as f64) * 8.0).round() as usize;
    let full_cells = (total_eighths / 8).min(width);
    let rem_eighths = total_eighths % 8;

    let mut filled = "█".repeat(full_cells);
    let mut used = full_cells;
    if used < width && rem_eighths > 0 {
        filled.push(SUBCELL_BLOCKS[rem_eighths]);
        used += 1;
    }
    let empty_count = width.saturating_sub(used);

    let mut spans = Vec::with_capacity(2);
    if !filled.is_empty() {
        spans.push(Span::styled(filled, Style::default().fg(fill_color)));
    }
    if empty_count > 0 {
        spans.push(Span::styled(
            "░".repeat(empty_count),
            Style::default().fg(track_color),
        ));
    }
    spans
}

/// Renders a high-density 2×4 Braille sparkline (`⠀`..`⣿`) from normalized `samples` (`0.0..=1.0`).
pub fn render_braille_sparkline(samples: &[f64], width: usize, color: Color) -> Line<'static> {
    if width == 0 {
        return Line::from("");
    }
    const LEFT_DOTS: [u8; 4] = [0x01, 0x02, 0x04, 0x40];
    const RIGHT_DOTS: [u8; 4] = [0x08, 0x10, 0x20, 0x80];

    let total_cols = width * 2;
    let mut out = String::with_capacity(width * 3);

    for cell_idx in 0..width {
        let mut bits: u8 = 0;
        for half in 0..2 {
            let col_idx = cell_idx * 2 + half;
            let val = if samples.is_empty() {
                0.0
            } else {
                let pos = (col_idx * samples.len()) / total_cols.max(1);
                samples[pos.min(samples.len() - 1)].clamp(0.0, 1.0)
            };
            let lit_rows = (val * 4.0).round().clamp(0.0, 4.0) as usize;
            let masks = if half == 0 { LEFT_DOTS } else { RIGHT_DOTS };
            for r in 0..lit_rows {
                bits |= masks[3 - r];
            }
        }
        let ch = char::from_u32(0x2800 + u32::from(bits)).unwrap_or('⠀');
        out.push(ch);
    }

    Line::from(Span::styled(out, Style::default().fg(color)))
}

/// Renders a quiet uppercase section label (`AGENTS`, `WORKSPACE`, `ROOMS`).
pub fn section_label_line(title: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        format!("  {title}"),
        Style::default()
            .fg(theme.text_muted)
            .add_modifier(Modifier::BOLD),
    ))
}
