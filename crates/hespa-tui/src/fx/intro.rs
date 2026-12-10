//! Startup intro: the Irukandji jellyfish logo and `HESPA` wordmark, morphing into the
//! live workspace.
//!
//! Timeline (~2,800ms total, instant-skip on any keypress or click):
//! 1. `0..900ms` — the procedural jellyfish ([`super::jelly`]) fades in with its soft halo;
//!    the bell pulses and the nematocyst beads travel down the tentacles for the whole intro.
//! 2. `650..1350ms` — the block `HESPA` wordmark coalesces (top→bottom luminance gradient).
//! 3. `1150..2250ms` — tagline and daemon/engine readiness fade in; calm hold.
//! 4. `2250..2800ms` — spatial curtain morph from the sidebar hairline outward, revealing the
//!    live rendered workspace underneath.
//!
//! The layout adapts to the terminal: stacked (jellyfish above the wordmark) when tall,
//! side-by-side around `80x24`, wordmark-only when tiny. The halo uses cell background colors
//! on truecolor terminals only; light themes invert the luminance mapping.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::easing::{clamp01, ease_out_cubic, ease_out_expo, lerp_color};
use super::jelly::render_jelly;
use super::logo::{
    ColorCaps, LogoLayout, LogoPalette, TAGLINE, TAGLINE_INTENSITY, WORDMARK_LARGE,
    fallback_wordmark, wordmark_row_intensity,
};
use crate::theme::Theme;

/// Total duration of the startup intro sequence in milliseconds.
pub const INTRO_TOTAL_MS: u64 = 2800;

const JELLY_FADE_MS: u64 = 900;
/// Duration of one bell pulse / bead step.
const PULSE_PERIOD_MS: f32 = 1600.0;
const WORDMARK_DELAY_MS: u64 = 650;
const WORDMARK_DELAY_SOLO_MS: u64 = 260;
const WORDMARK_COALESCE_MS: u64 = 700;
const TAGLINE_DELAY_MS: u64 = 1150;
const STATUS_DELAY_MS: u64 = 1350;
const MORPH_START_MS: u64 = 2250;

const SHADE_RAMP: &[char] = &['·', '░', '▒', '▓'];

/// Live playback state for the startup intro sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntroState {
    pub elapsed_ms: u64,
    pub total_ms: u64,
}

impl IntroState {
    pub const fn new() -> Self {
        Self {
            elapsed_ms: 0,
            total_ms: INTRO_TOTAL_MS,
        }
    }

    /// Advances playback by `dt_ms`; returns `true` when the intro has finished.
    pub fn advance(&mut self, dt_ms: u64) -> bool {
        self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
        self.elapsed_ms >= self.total_ms
    }

    /// Normalized progress across `[0.0, 1.0]`.
    pub fn progress(&self) -> f32 {
        if self.total_ms == 0 {
            return 1.0;
        }
        clamp01(self.elapsed_ms as f32 / self.total_ms as f32)
    }
}

impl Default for IntroState {
    fn default() -> Self {
        Self::new()
    }
}

/// Context displayed subtly beneath the logo.
#[derive(Debug, Clone)]
pub struct IntroContext {
    pub version: String,
    pub host_name: String,
    pub connected: bool,
    pub demo_mode: bool,
    pub engines: Vec<(String, bool)>,
    pub sidebar_width: u16,
    /// Terminal color depth (halo only on truecolor).
    pub color_caps: ColorCaps,
}

/// Phase-4 curtain: cells within `radius` of the sidebar split already show the workspace.
#[derive(Debug, Clone, Copy)]
struct Reveal {
    morph_t: f32,
    split_x: f32,
    cy: f32,
    radius: f32,
}

impl Reveal {
    #[inline]
    fn distance(&self, x: u16, y: u16) -> f32 {
        (f32::from(x) - self.split_x).abs() + (f32::from(y) - self.cy).abs() * 0.35
    }

    #[inline]
    fn hides(&self, x: u16, y: u16) -> bool {
        self.morph_t > 0.0 && self.distance(x, y) < self.radius
    }
}

/// Renders the active intro frame onto `buf` *after* the workspace has already been
/// rendered underneath, enabling Phase 4's seamless morph directly into the live UI.
pub fn render_intro_overlay(
    buf: &mut Buffer,
    area: Rect,
    intro: &IntroState,
    theme: &Theme,
    ctx: &IntroContext,
) {
    let clipped = area.intersection(*buf.area());
    if clipped.width < 24 || clipped.height < 10 {
        return;
    }
    let palette = LogoPalette::new(theme, ctx.color_caps);
    let elapsed = intro.elapsed_ms;
    let morph_t = if elapsed >= MORPH_START_MS {
        ease_out_expo(
            (elapsed.saturating_sub(MORPH_START_MS)) as f32
                / (intro.total_ms.saturating_sub(MORPH_START_MS).max(1)) as f32,
        )
    } else {
        0.0
    };
    let split_x = if ctx.sidebar_width > 0 && ctx.sidebar_width < clipped.width {
        clipped.x.saturating_add(ctx.sidebar_width)
    } else {
        clipped.x.saturating_add(clipped.width / 2)
    };
    let reveal = Reveal {
        morph_t,
        split_x: f32::from(split_x),
        cy: f32::from(clipped.y) + f32::from(clipped.height) * 0.46,
        radius: morph_t * f32::from(clipped.width.max(1)) * 1.15,
    };
    let morph_fade = 1.0 - clamp01(morph_t * 1.45);

    // 1. Canvas curtain (the revealed region keeps the live workspace, with a hairline glow).
    let edge_peak = if palette.light {
        theme.text
    } else {
        theme.shimmer_peak
    };
    for y in clipped.y..clipped.bottom() {
        for x in clipped.x..clipped.right() {
            if reveal.hides(x, y) {
                let edge_dist = reveal.radius - reveal.distance(x, y);
                if edge_dist < 2.2
                    && let Some(cell) = buf.cell_mut((x, y))
                    && cell.fg != Color::Reset
                {
                    let glow = (1.0 - edge_dist / 2.2) * 0.45 * (1.0 - morph_t * 0.6);
                    cell.set_fg(lerp_color(cell.fg, edge_peak, glow));
                }
                continue;
            }
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_symbol(" ");
                cell.set_style(Style::default().fg(theme.text_muted).bg(theme.bg));
            }
        }
    }

    // 2. Jellyfish with halo.
    let layout = LogoLayout::choose(clipped, 2);
    if let Some(jrect) = layout.jelly() {
        let alpha = ease_out_cubic(elapsed as f32 / JELLY_FADE_MS as f32) * morph_fade;
        if alpha > 0.0 {
            let t = elapsed as f32 / PULSE_PERIOD_MS;
            draw_jelly(buf, jrect, t, &palette, alpha, &reveal);
        }
    }

    // 3. Wordmark.
    let (wordmark, wm_x, wm_y): (&[&str], u16, u16) = match layout {
        LogoLayout::Stacked { wordmark_y, .. } => (
            WORDMARK_LARGE,
            centered_x(clipped, width_of(WORDMARK_LARGE)),
            wordmark_y,
        ),
        LogoLayout::Side {
            wordmark_x,
            wordmark_y,
            ..
        } => (WORDMARK_LARGE, wordmark_x, wordmark_y),
        LogoLayout::WordmarkOnly => {
            let wm = fallback_wordmark(clipped);
            let h = wm.len() as u16;
            let y = clipped
                .y
                .saturating_add(clipped.height.saturating_sub(h + 4) / 2);
            (wm, centered_x(clipped, width_of(wm)), y)
        }
    };
    let wm_delay = if layout.jelly().is_some() {
        WORDMARK_DELAY_MS
    } else {
        WORDMARK_DELAY_SOLO_MS
    };
    let coalesce_p = clamp01(elapsed.saturating_sub(wm_delay) as f32 / WORDMARK_COALESCE_MS as f32);
    if elapsed >= wm_delay && morph_fade > 0.0 {
        draw_wordmark(
            buf,
            clipped,
            wordmark,
            (wm_x, wm_y),
            coalesce_p,
            morph_fade,
            &palette,
            &reveal,
        );
    }

    // 4. Tagline, readiness strip and skip hint.
    let wm_h = wordmark.len() as u16;
    let tagline_y = match layout {
        LogoLayout::Stacked { tagline_y, .. } | LogoLayout::Side { tagline_y, .. } => tagline_y,
        LogoLayout::WordmarkOnly => wm_y.saturating_add(wm_h).saturating_add(1),
    };
    let text_x = |text: &str| match layout {
        LogoLayout::Side { wordmark_x, .. } => Some(wordmark_x.saturating_add(2)),
        _ => {
            let w = UnicodeWidthStr::width(text) as u16;
            (w <= clipped.width).then(|| centered_x(clipped, w))
        }
    };
    if elapsed >= TAGLINE_DELAY_MS {
        let p = clamp01(elapsed.saturating_sub(TAGLINE_DELAY_MS) as f32 / 360.0) * morph_fade;
        let tagline = if clipped.width >= 40 {
            TAGLINE
        } else {
            "autonomous agents"
        };
        if let Some(x) = text_x(tagline) {
            let fg = palette.fg(TAGLINE_INTENSITY, p);
            draw_str(buf, clipped, (x, tagline_y), tagline, fg, theme.bg, &reveal);
        }
    }

    let status_y = tagline_y.saturating_add(2);
    if elapsed >= STATUS_DELAY_MS {
        let p = clamp01(elapsed.saturating_sub(STATUS_DELAY_MS) as f32 / 340.0) * morph_fade;
        let max_w = match layout {
            LogoLayout::Side { wordmark_x, .. } => {
                clipped.right().saturating_sub(wordmark_x.saturating_add(2))
            }
            _ => clipped.width,
        };
        if let Some(status) = status_line(ctx, max_w)
            && let Some(x) = text_x(&status)
        {
            let fg = palette.fg(0.30, p);
            draw_str(buf, clipped, (x, status_y), &status, fg, theme.bg, &reveal);
        }
    }

    let hint_y = clipped.y.saturating_add(clipped.height.saturating_sub(2));
    if hint_y > status_y && elapsed >= 200 {
        let p = clamp01(elapsed.saturating_sub(200) as f32 / 220.0) * morph_fade * 0.65;
        let hint = "press any key to skip";
        let fg = palette.fg(0.30, p);
        let x = centered_x(clipped, UnicodeWidthStr::width(hint) as u16);
        draw_str(buf, clipped, (x, hint_y), hint, fg, theme.bg, &reveal);
    }
}

/// Draws a rasterized jellyfish frame into `rect`.
fn draw_jelly(
    buf: &mut Buffer,
    rect: Rect,
    t: f32,
    palette: &LogoPalette,
    alpha: f32,
    reveal: &Reveal,
) {
    let frame = render_jelly(rect.width, rect.height, t);
    let area = *buf.area();
    for row in 0..rect.height {
        for col in 0..rect.width {
            let (x, y) = (rect.x.saturating_add(col), rect.y.saturating_add(row));
            if !area.contains((x, y).into()) || reveal.hides(x, y) {
                continue;
            }
            let Some(jc) = frame.cell(col, row) else {
                continue;
            };
            let bg = palette.glow_bg(jc.glow, alpha);
            if let Some(cell) = buf.cell_mut((x, y)) {
                if jc.mask != 0 && palette.visible(jc.fg, alpha) {
                    cell.set_symbol(jc.glyph());
                    cell.set_style(Style::default().fg(palette.fg(jc.fg, alpha)).bg(bg));
                } else {
                    cell.set_symbol(" ");
                    cell.set_bg(bg);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_wordmark(
    buf: &mut Buffer,
    clipped: Rect,
    wordmark: &[&str],
    (start_x, start_y): (u16, u16),
    coalesce_p: f32,
    morph_fade: f32,
    palette: &LogoPalette,
    reveal: &Reveal,
) {
    let wm_w = width_of(wordmark);
    let half_w = (f32::from(wm_w) * 0.5).max(1.0);
    // Subtle 1-row settle at the start of the coalesce.
    let settle = u16::from(coalesce_p < 0.30);
    for (r_idx, row) in wordmark.iter().enumerate() {
        let y = start_y.saturating_add(r_idx as u16).saturating_add(settle);
        if y >= clipped.bottom() {
            continue;
        }
        let target = wordmark_row_intensity(r_idx);
        for (c_idx, ch) in row.chars().enumerate() {
            let x = start_x.saturating_add(c_idx as u16);
            if x >= clipped.right() || ch == ' ' || reveal.hides(x, y) {
                continue;
            }
            // Center-outward stagger.
            let dist_center = ((c_idx as f32) - half_w).abs() / half_w;
            let local_p = clamp01(coalesce_p * 1.45 - dist_center * 0.45);
            if local_p <= 0.02 {
                continue;
            }
            let (glyph, v, a) = if local_p < 0.72 {
                let k = local_p / 0.72;
                let idx =
                    ((k * SHADE_RAMP.len() as f32).floor() as usize).min(SHADE_RAMP.len() - 1);
                (SHADE_RAMP[idx], target * 0.6, k)
            } else {
                (ch, target, 1.0)
            };
            let fg = palette.fg(v, a * morph_fade);
            if let Some(cell) = buf.cell_mut((x, y)) {
                let mut tmp = [0u8; 4];
                cell.set_symbol(glyph.encode_utf8(&mut tmp));
                cell.set_style(
                    Style::default()
                        .fg(fg)
                        .bg(palette.bg)
                        .add_modifier(Modifier::BOLD),
                );
            }
        }
    }
}

/// Readiness strip, trimmed (version, then engines) until it fits `max_w` columns.
fn status_line(ctx: &IntroContext, max_w: u16) -> Option<String> {
    let conn = if ctx.demo_mode {
        "● demo workspace"
    } else if ctx.connected {
        "● daemon live"
    } else {
        "◌ connecting daemon"
    };
    let avail: Vec<&str> = ctx
        .engines
        .iter()
        .filter(|(_, ok)| *ok)
        .map(|(n, _)| n.as_str())
        .collect();
    let tail = if avail.is_empty() {
        ctx.host_name.clone()
    } else {
        avail.join(" · ")
    };
    let mut candidates = Vec::with_capacity(3);
    if !ctx.version.is_empty() {
        candidates.push(format!("v{}  ·  {conn}  ·  {tail}", ctx.version));
    }
    candidates.push(format!("{conn}  ·  {tail}"));
    candidates.push(conn.to_owned());
    candidates
        .into_iter()
        .find(|c| UnicodeWidthStr::width(c.as_str()) <= usize::from(max_w))
}

fn width_of(lines: &[&str]) -> u16 {
    lines
        .iter()
        .map(|l| UnicodeWidthStr::width(*l) as u16)
        .max()
        .unwrap_or(0)
}

fn centered_x(clipped: Rect, w: u16) -> u16 {
    clipped
        .x
        .saturating_add(clipped.width.saturating_sub(w) / 2)
}

fn draw_str(
    buf: &mut Buffer,
    clipped: Rect,
    (start_x, y): (u16, u16),
    text: &str,
    fg: Color,
    bg: Color,
    reveal: &Reveal,
) {
    if y >= clipped.bottom() || y < clipped.y {
        return;
    }
    let mut cursor_x = start_x;
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
        if cursor_x.saturating_add(cw) > clipped.right() {
            break;
        }
        if !reveal.hides(cursor_x, y)
            && let Some(cell) = buf.cell_mut((cursor_x, y))
        {
            let mut tmp = [0u8; 4];
            cell.set_symbol(ch.encode_utf8(&mut tmp));
            cell.set_style(Style::default().fg(fg).bg(bg));
        }
        cursor_x = cursor_x.saturating_add(cw);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn ctx(caps: ColorCaps) -> IntroContext {
        IntroContext {
            version: "0.4.4".to_owned(),
            host_name: "local".to_owned(),
            connected: true,
            demo_mode: true,
            engines: vec![("claude".to_owned(), true), ("codex".to_owned(), false)],
            sidebar_width: 30,
            color_caps: caps,
        }
    }

    fn render(w: u16, h: u16, ms: u64, theme: &Theme, caps: ColorCaps) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        let intro = IntroState {
            elapsed_ms: ms,
            total_ms: INTRO_TOTAL_MS,
        };
        let c = ctx(caps);
        terminal
            .draw(|f| {
                let area = f.area();
                render_intro_overlay(f.buffer_mut(), area, &intro, theme, &c);
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn text(buf: &Buffer) -> String {
        let a = buf.area;
        let mut s = String::new();
        for y in 0..a.height {
            for x in 0..a.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        s
    }

    fn has_quadrants(buf: &Buffer) -> bool {
        let t = text(buf);
        ["▘", "▝", "▖", "▗", "▞", "▚", "▛", "▜", "▙", "▟"]
            .iter()
            .any(|q| t.contains(q))
    }

    #[test]
    fn renders_every_size_and_phase_without_panicking() {
        let themes = [Theme::neutral(), Theme::light()];
        let caps = [ColorCaps::TrueColor, ColorCaps::Ansi256, ColorCaps::Ansi16];
        for (w, h) in [
            (24, 10),
            (40, 12),
            (80, 24),
            (100, 30),
            (120, 40),
            (140, 45),
            (250, 80),
        ] {
            for ms in [0, 120, 700, 1500, 2400, 2790, 5000] {
                for theme in &themes {
                    for cap in caps {
                        let _ = render(w, h, ms, theme, cap);
                    }
                }
            }
        }
    }

    #[test]
    fn hero_hold_shows_jelly_wordmark_tagline_and_status() {
        for (w, h) in [(80, 24), (140, 45)] {
            let buf = render(w, h, 1800, &Theme::neutral(), ColorCaps::TrueColor);
            let t = text(&buf);
            assert!(has_quadrants(&buf), "{w}x{h} jellyfish missing:\n{t}");
            assert!(t.contains("██   ██ ██      ██"), "{w}x{h} wordmark missing");
            assert!(t.contains(TAGLINE), "{w}x{h} tagline missing");
            assert!(t.contains("demo workspace"), "{w}x{h} status missing");
            assert!(t.contains("press any key to skip"));
        }
    }

    #[test]
    fn tiny_terminals_fall_back_to_wordmark_only() {
        let buf = render(44, 12, 1800, &Theme::neutral(), ColorCaps::TrueColor);
        assert!(!has_quadrants(&buf));
        assert!(text(&buf).contains("█▀▀█"));
    }

    #[test]
    fn halo_only_on_truecolor() {
        let bg = Theme::neutral().bg;
        let lit_bg = |buf: &Buffer| {
            buf.content()
                .iter()
                .filter(|c| c.bg != bg && c.bg != Color::Reset)
                .count()
        };
        let tc = render(140, 45, 1800, &Theme::neutral(), ColorCaps::TrueColor);
        assert!(lit_bg(&tc) > 50, "truecolor should draw a halo");
        let c256 = render(140, 45, 1800, &Theme::neutral(), ColorCaps::Ansi256);
        assert_eq!(lit_bg(&c256), 0, "256-color must not draw a halo");
        assert!(
            c256.content()
                .iter()
                .any(|c| matches!(c.fg, Color::Indexed(232..=255)))
        );
    }

    #[test]
    fn light_theme_draws_dark_ink_on_light_canvas() {
        let buf = render(140, 45, 1800, &Theme::light(), ColorCaps::TrueColor);
        let darkest = buf
            .content()
            .iter()
            .filter(|c| c.symbol() == "█")
            .filter_map(|c| match c.fg {
                Color::Rgb(r, g, b) => Some(u16::from(r) + u16::from(g) + u16::from(b)),
                _ => None,
            })
            .min()
            .unwrap();
        assert!(darkest < 120, "light theme should draw ink, got {darkest}");
    }

    #[test]
    fn jelly_fades_in_before_the_wordmark() {
        let early = render(140, 45, 300, &Theme::neutral(), ColorCaps::TrueColor);
        assert!(has_quadrants(&early));
        assert!(!text(&early).contains("██   ██ ██      ██"));
    }

    #[test]
    fn morph_reveals_the_workspace() {
        let full = render(100, 30, 2799, &Theme::neutral(), ColorCaps::TrueColor);
        assert!(!text(&full).contains(TAGLINE));
    }
}
