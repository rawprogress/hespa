//! Hespa logo composition: terminal color capabilities, the monochrome luminance palette
//! (inverted on light themes), the `HESPA` block wordmark and the size-adaptive layout that
//! places the procedural jellyfish ([`super::jelly`]) next to or above the wordmark.

use ratatui::layout::Rect;
use ratatui::style::Color;

use super::easing::{color_to_rgb, lerp_color};
use crate::theme::Theme;

/// Tagline shown beneath the wordmark.
pub const TAGLINE: &str = "autonomous agents · while you sleep";

/// 5-row block wordmark for `HESPA` (39 display columns).
pub const WORDMARK_LARGE: &[&str] = &[
    "██   ██ ███████ ███████ ██████   █████ ",
    "██   ██ ██      ██      ██   ██ ██   ██",
    "███████ █████   ███████ ██████  ███████",
    "██   ██ ██           ██ ██      ██   ██",
    "██   ██ ███████ ███████ ██      ██   ██",
];

/// Compact 3-row wordmark for narrow terminals.
pub const WORDMARK_COMPACT: &[&str] = &[
    "█  █ █▀▀▀ █▀▀▀ █▀▀█ █▀▀█",
    "█▀▀█ █▀▀  ▀▀▀█ █▀▀▀ █▀▀█",
    "▀  ▀ ▀▀▀▀ ▀▀▀▀ ▀    ▀  ▀",
];

/// Single-row fallback wordmark for tiny terminals.
pub const WORDMARK_TINY: &[&str] = &["H E S P A"];

const WORDMARK_LARGE_W: u16 = 39;
const WORDMARK_LARGE_H: u16 = 5;
const TAGLINE_W: u16 = 35;

/// Row intensity for the wordmark's top→bottom gradient.
pub fn wordmark_row_intensity(row: usize) -> f32 {
    (1.0 - row as f32 * 0.11).clamp(0.0, 1.0)
}

/// Intensity used for the tagline.
pub const TAGLINE_INTENSITY: f32 = 0.42;

/// Color depth supported by the attached terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorCaps {
    /// 24-bit RGB: smooth grayscale ramp plus background halo.
    TrueColor,
    /// xterm 256-color: grayscale ramp (`232..=255`), no halo.
    Ansi256,
    /// Basic 16-color: four gray levels, no halo.
    Ansi16,
}

impl ColorCaps {
    /// Detects color depth from terminal environment variables.
    pub fn detect() -> Self {
        let get = |k: &str| std::env::var(k).unwrap_or_default();
        Self::from_env(&get("COLORTERM"), &get("TERM"), &get("TERM_PROGRAM"))
    }

    /// Pure detection from `COLORTERM`, `TERM` and `TERM_PROGRAM` values.
    pub fn from_env(colorterm: &str, term: &str, term_program: &str) -> Self {
        let ct = colorterm.to_ascii_lowercase();
        if ct.contains("truecolor") || ct.contains("24bit") {
            return Self::TrueColor;
        }
        let term = term.to_ascii_lowercase();
        if term.contains("direct") || term.contains("truecolor") {
            return Self::TrueColor;
        }
        // Terminals known to support 24-bit color even when `COLORTERM` is not exported
        // (e.g. through `ssh` or `sudo`).
        let tp = term_program.to_ascii_lowercase();
        if [
            "iterm.app",
            "wezterm",
            "vscode",
            "ghostty",
            "kitty",
            "alacritty",
        ]
        .iter()
        .any(|p| tp == *p)
        {
            return Self::TrueColor;
        }
        if term.contains("256") {
            return Self::Ansi256;
        }
        Self::Ansi16
    }

    /// Whether background-color halos should be drawn.
    pub fn supports_glow(self) -> bool {
        self == Self::TrueColor
    }
}

/// Maps logo intensities to monochrome colors for a theme and terminal.
///
/// On dark themes intensity `1.0` is white; on light themes the mapping is inverted so
/// `1.0` is near-black ink and the translucent bell reads as a faint gray wash.
#[derive(Debug, Clone, Copy)]
pub struct LogoPalette {
    pub caps: ColorCaps,
    pub light: bool,
    pub bg: Color,
    lo: Color,
    hi: Color,
    glow_strength: f32,
}

impl LogoPalette {
    pub fn new(theme: &Theme, caps: ColorCaps) -> Self {
        let light = theme.is_light();
        let hi = if light {
            Color::Rgb(9, 9, 11)
        } else {
            Color::Rgb(255, 255, 255)
        };
        let lo = lerp_color(theme.bg, hi, 0.06);
        Self {
            caps,
            light,
            bg: theme.bg,
            lo,
            hi,
            glow_strength: if light { 0.07 } else { 0.17 },
        }
    }

    /// Foreground color for intensity `v`, faded toward the canvas by `alpha`.
    pub fn fg(&self, v: f32, alpha: f32) -> Color {
        let rgb = lerp_color(self.bg, lerp_color(self.lo, self.hi, v), alpha);
        self.quantize(rgb)
    }

    /// Background halo color for glow intensity `g`, or the plain canvas when the terminal
    /// cannot render smooth RGB backgrounds.
    pub fn glow_bg(&self, g: f32, alpha: f32) -> Color {
        if !self.caps.supports_glow() {
            return self.bg;
        }
        lerp_color(self.bg, self.hi, g * self.glow_strength * alpha)
    }

    /// Whether a glyph at intensity `v` (after fade) should be drawn at all.
    pub fn visible(&self, v: f32, alpha: f32) -> bool {
        match self.caps {
            ColorCaps::TrueColor | ColorCaps::Ansi256 => alpha > 0.02,
            // 16-color terminals cannot fade; pop glyphs in once the fade is underway.
            ColorCaps::Ansi16 => alpha > 0.35 && v > 0.04,
        }
    }

    fn quantize(&self, c: Color) -> Color {
        match self.caps {
            ColorCaps::TrueColor => c,
            ColorCaps::Ansi256 => {
                let (r, g, b) = color_to_rgb(c, (128, 128, 128));
                let l = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
                // xterm grayscale ramp: index 232 = 8, step 10, index 255 = 238.
                let idx = (f32::from(l.saturating_sub(8)) / 10.0)
                    .round()
                    .clamp(0.0, 23.0) as u8;
                Color::Indexed(232 + idx)
            }
            ColorCaps::Ansi16 => {
                let (r, g, b) = color_to_rgb(c, (128, 128, 128));
                let l = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
                match l {
                    0..=40 => Color::Black,
                    41..=110 => Color::DarkGray,
                    111..=200 => Color::Gray,
                    _ => Color::White,
                }
            }
        }
    }
}

/// Size-adaptive arrangement of the logo inside an area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoLayout {
    /// Jellyfish on top, wordmark and tagline centered beneath.
    Stacked {
        jelly: Rect,
        wordmark_y: u16,
        tagline_y: u16,
    },
    /// Jellyfish on the left, wordmark and tagline to its right.
    Side {
        jelly: Rect,
        wordmark_x: u16,
        wordmark_y: u16,
        tagline_y: u16,
    },
    /// No room for the jellyfish: wordmark only.
    WordmarkOnly,
}

impl LogoLayout {
    /// Picks the richest layout that fits `area` (leaving the bottom two rows for a hint).
    ///
    /// `extra_rows` reserves space under the tagline (e.g. a status line).
    pub fn choose(area: Rect, extra_rows: u16) -> Self {
        let (w, h) = (area.width, area.height);
        // Stacked: jelly + gap + 5 wordmark rows + gap + tagline + extras + 2 hint rows.
        let stacked_overhead = 1 + WORDMARK_LARGE_H + 1 + 1 + extra_rows + 3;
        let jr = h.saturating_sub(stacked_overhead).min(30);
        if jr >= 16 && w >= WORDMARK_LARGE_W + 4 {
            let jc = (jr * 15 / 7).min(w.saturating_sub(4)).min(64);
            let content_h = jr + stacked_overhead - 3;
            let top = area.y + h.saturating_sub(content_h + 2) / 2;
            let jelly = Rect::new(area.x + w.saturating_sub(jc) / 2, top, jc, jr);
            let wordmark_y = top + jr + 1;
            return Self::Stacked {
                jelly,
                wordmark_y,
                tagline_y: wordmark_y + WORDMARK_LARGE_H + 1,
            };
        }

        // Side by side: jelly box left, text block right.
        let jr = h.saturating_sub(3).min(26);
        let jc = (u32::from(jr) * 148 / 100) as u16;
        let gap = 3;
        let total_w = jc + gap + WORDMARK_LARGE_W.max(TAGLINE_W);
        if jr >= 12 && total_w + 2 <= w {
            let left = area.x + (w - total_w) / 2;
            let top = area.y + h.saturating_sub(jr + 2) / 2;
            let jelly = Rect::new(left, top, jc, jr);
            // Center the wordmark on the lower bell, keeping the whole text block inside.
            let text_h = WORDMARK_LARGE_H + 2 + extra_rows;
            let wordmark_y = (top + jr * 35 / 100)
                .saturating_sub(WORDMARK_LARGE_H / 2)
                .min((top + jr).saturating_sub(text_h))
                .max(top);
            return Self::Side {
                jelly,
                wordmark_x: left + jc + gap,
                wordmark_y,
                tagline_y: wordmark_y + WORDMARK_LARGE_H + 1,
            };
        }
        Self::WordmarkOnly
    }

    /// The jellyfish box, when the layout has one.
    pub fn jelly(&self) -> Option<Rect> {
        match self {
            Self::Stacked { jelly, .. } | Self::Side { jelly, .. } => Some(*jelly),
            Self::WordmarkOnly => None,
        }
    }
}

/// Wordmark variant for the wordmark-only layout.
pub fn fallback_wordmark(area: Rect) -> &'static [&'static str] {
    if area.width >= 56 && area.height >= 16 {
        WORDMARK_LARGE
    } else if area.width >= 32 {
        WORDMARK_COMPACT
    } else {
        WORDMARK_TINY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_caps_detection() {
        assert_eq!(
            ColorCaps::from_env("truecolor", "xterm-256color", ""),
            ColorCaps::TrueColor
        );
        assert_eq!(ColorCaps::from_env("24bit", "", ""), ColorCaps::TrueColor);
        assert_eq!(
            ColorCaps::from_env("", "xterm-256color", "iTerm.app"),
            ColorCaps::TrueColor
        );
        assert_eq!(
            ColorCaps::from_env("", "xterm-256color", "Apple_Terminal"),
            ColorCaps::Ansi256
        );
        assert_eq!(ColorCaps::from_env("", "xterm", ""), ColorCaps::Ansi16);
        assert_eq!(ColorCaps::from_env("", "", ""), ColorCaps::Ansi16);
    }

    #[test]
    fn layout_selection_by_terminal_size() {
        let pick = |w, h| LogoLayout::choose(Rect::new(0, 0, w, h), 2);
        assert!(matches!(pick(140, 45), LogoLayout::Stacked { .. }));
        assert!(matches!(pick(120, 40), LogoLayout::Stacked { .. }));
        assert!(matches!(pick(80, 24), LogoLayout::Side { .. }));
        assert!(matches!(pick(100, 24), LogoLayout::Side { .. }));
        assert_eq!(pick(50, 20), LogoLayout::WordmarkOnly);
        assert_eq!(pick(30, 10), LogoLayout::WordmarkOnly);
        assert_eq!(pick(0, 0), LogoLayout::WordmarkOnly);
    }

    #[test]
    fn layouts_stay_inside_the_area() {
        for (w, h) in [
            (80, 24),
            (100, 30),
            (140, 45),
            (220, 70),
            (60, 50),
            (81, 15),
        ] {
            let area = Rect::new(3, 2, w, h);
            let layout = LogoLayout::choose(area, 2);
            if let Some(j) = layout.jelly() {
                assert!(area.contains(j.as_position()), "{w}x{h}: {layout:?}");
                assert!(j.right() <= area.right() && j.bottom() <= area.bottom());
            }
            match layout {
                LogoLayout::Stacked { tagline_y, .. } => {
                    assert!(tagline_y + 2 < area.bottom(), "{w}x{h}");
                }
                LogoLayout::Side {
                    wordmark_x,
                    tagline_y,
                    ..
                } => {
                    assert!(wordmark_x + WORDMARK_LARGE_W <= area.right(), "{w}x{h}");
                    assert!(tagline_y < area.bottom(), "{w}x{h}");
                }
                LogoLayout::WordmarkOnly => {}
            }
        }
    }

    #[test]
    fn light_theme_inverts_the_luminance_mapping() {
        let lum = |c: Color| {
            let (r, g, b) = color_to_rgb(c, (0, 0, 0));
            u16::from(r) + u16::from(g) + u16::from(b)
        };
        let dark = LogoPalette::new(&Theme::neutral(), ColorCaps::TrueColor);
        let light = LogoPalette::new(&Theme::light(), ColorCaps::TrueColor);
        assert!(lum(dark.fg(1.0, 1.0)) > lum(dark.fg(0.1, 1.0)));
        assert!(lum(light.fg(1.0, 1.0)) < lum(light.fg(0.1, 1.0)));
        // Glow brightens a dark canvas and darkens a light one.
        assert!(lum(dark.glow_bg(1.0, 1.0)) > lum(Theme::neutral().bg));
        assert!(lum(light.glow_bg(1.0, 1.0)) < lum(Theme::light().bg));
        // Fully faded glyphs collapse onto the canvas color.
        assert_eq!(dark.fg(1.0, 0.0), Theme::neutral().bg);
    }

    #[test]
    fn reduced_color_terminals_drop_the_halo_and_quantize() {
        let p256 = LogoPalette::new(&Theme::neutral(), ColorCaps::Ansi256);
        assert_eq!(p256.glow_bg(1.0, 1.0), Theme::neutral().bg);
        assert!(matches!(p256.fg(0.8, 1.0), Color::Indexed(232..=255)));
        let p16 = LogoPalette::new(&Theme::neutral(), ColorCaps::Ansi16);
        assert_eq!(p16.fg(1.0, 1.0), Color::White);
        assert_eq!(p16.glow_bg(1.0, 1.0), Theme::neutral().bg);
        let p16_light = LogoPalette::new(&Theme::light(), ColorCaps::Ansi16);
        assert_eq!(p16_light.fg(1.0, 1.0), Color::Black);
    }
}
