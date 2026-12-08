//! Post-processing cell effects operating directly on Ratatui's `Buffer`.
//!
//! Inspired by shader-like cell transforms (`tachyonfx`), implemented in pure
//! zero-dependency safe Rust (`unsafe_code = "forbid"`).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use super::easing::{blend_toward, clamp01, ease_out_cubic, ease_out_expo, lerp_color};
use crate::theme::Theme;

/// Returns `true` when `color` is perceptually light (average RGB >= 128).
const fn is_light_color(color: Color) -> bool {
    match color {
        Color::Rgb(r, g, b) => ((r as u16) + (g as u16) + (b as u16)) / 3 >= 128,
        _ => false,
    }
}

/// Dims every rendered cell inside `area` smoothly, creating a clean architectural
/// backdrop scrim behind centered floating dialogs.
///
/// On dark themes, cells dim toward `bg` (62% max). On light themes, a gentle dark
/// translucent veil (`Rgb(24, 24, 27)` at ~22%) dims the canvas instead of washing
/// it out to pure white.
pub fn apply_backdrop_scrim(buf: &mut Buffer, area: Rect, bg: Color, progress: f32) {
    let eased = ease_out_cubic(progress);
    let light = is_light_color(bg);
    let (target, fg_strength, bg_strength) = if light {
        (Color::Rgb(24, 24, 27), 0.22 * eased, 0.22 * eased)
    } else {
        (bg, 0.62 * eased, 0.62 * 0.85 * eased)
    };
    if fg_strength <= 0.005 {
        return;
    }
    let clipped = area.intersection(*buf.area());
    for y in clipped.y..clipped.y.saturating_add(clipped.height) {
        for x in clipped.x..clipped.x.saturating_add(clipped.width) {
            if let Some(cell) = buf.cell_mut((x, y)) {
                let fg = match cell.fg {
                    Color::Reset => target,
                    c => blend_toward(c, target, fg_strength),
                };
                let cell_bg = match cell.bg {
                    Color::Reset => blend_toward(bg, target, bg_strength),
                    c => blend_toward(c, target, bg_strength),
                };
                cell.set_fg(fg);
                cell.set_bg(cell_bg);
            }
        }
    }
}

/// Applies a crisp 140ms diagonal luminance reveal sweep across `area` when switching
/// between full-canvas workspace views.
pub fn apply_diagonal_sweep(buf: &mut Buffer, area: Rect, theme: &Theme, progress: f32) {
    let p = ease_out_expo(progress);
    if p >= 0.995 || area.width == 0 || area.height == 0 {
        return;
    }
    let clipped = area.intersection(*buf.area());
    let span = f32::from(clipped.width) + f32::from(clipped.height) * 1.4;
    let wave_head = p * (span + 18.0) - 6.0;

    for y in clipped.y..clipped.y.saturating_add(clipped.height) {
        let dy = f32::from(y.saturating_sub(clipped.y));
        for x in clipped.x..clipped.x.saturating_add(clipped.width) {
            let dx = f32::from(x.saturating_sub(clipped.x));
            let pos = dx + dy * 1.4;
            let dist = pos - wave_head;
            if let Some(cell) = buf.cell_mut((x, y)) {
                if dist > 4.0 {
                    // Ahead of the sweep wave: softly dimmed toward canvas bg.
                    let fade = clamp01((dist - 4.0) / 14.0) * 0.72;
                    if cell.fg != Color::Reset {
                        cell.set_fg(blend_toward(cell.fg, theme.bg, fade));
                    }
                    if cell.bg != Color::Reset {
                        cell.set_bg(blend_toward(cell.bg, theme.bg, fade * 0.7));
                    }
                } else if dist > -6.0 {
                    // Subtle silver-zinc specular crest right at the leading edge.
                    let crest = (1.0 - (dist.abs() / 6.0)).clamp(0.0, 1.0) * 0.24 * (1.0 - p * 0.5);
                    if cell.fg != Color::Reset && cell.symbol() != " " {
                        cell.set_fg(lerp_color(cell.fg, theme.shimmer_peak, crest));
                    }
                }
            }
        }
    }
}

/// Sweeps a gentle specular light highlight across a single status/thinking/streaming
/// strip in `area`, giving live AI activity an effortless tactile pulse.
pub fn apply_shimmer_band(buf: &mut Buffer, area: Rect, peak: Color, clock_ms: u64) {
    let clipped = area.intersection(*buf.area());
    if clipped.width == 0 || clipped.height == 0 {
        return;
    }
    let period_ms = 1800.0_f32;
    let phase = ((clock_ms % 1800) as f32) / period_ms;
    let width_f = f32::from(clipped.width);
    let band_center = phase * (width_f + 20.0) - 10.0;
    let band_half_width = 7.5_f32;

    for y in clipped.y..clipped.y.saturating_add(clipped.height) {
        for x in clipped.x..clipped.x.saturating_add(clipped.width) {
            let dx = f32::from(x.saturating_sub(clipped.x));
            let dist = (dx - band_center).abs();
            if dist < band_half_width
                && let Some(cell) = buf.cell_mut((x, y))
                && cell.symbol() != " "
                && cell.fg != Color::Reset
            {
                let norm = 1.0 - (dist / band_half_width);
                let wave = 0.5 * (1.0 - (std::f32::consts::PI * norm).cos());
                cell.set_fg(lerp_color(cell.fg, peak, wave * 0.65));
            }
        }
    }
}

/// Computes a smooth breathing status color for live daemon / active agent dots.
pub fn pulse_color(base: Color, bg: Color, clock_ms: u64, enabled: bool) -> Color {
    if !enabled {
        return base;
    }
    let phase = ((clock_ms % 2400) as f32) / 2400.0;
    let wave = 0.5 + 0.5 * (phase * std::f32::consts::TAU).sin();
    // Stay crisp (never disappear): oscillate softly between 72% and 100% intensity.
    let dim_amount = (1.0 - wave) * 0.28;
    blend_toward(base, bg, dim_amount)
}
