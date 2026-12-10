//! Semantic theme system for Hespa (TOML-configurable).
//!
//! Defaults to a clean, high-contrast neutral dark palette. Custom palettes
//! can be loaded from any TOML file via [`Theme::from_toml_file`] or
//! [`Theme::resolve`].

use std::path::Path;

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

/// Semantic color palette consumed by all TUI widgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    pub bg: Color,
    pub surface: Color,
    pub surface_elevated: Color,
    pub surface_active: Color,
    pub border: Color,
    pub border_focus: Color,
    pub text: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub accent_secondary: Color,
    pub user_badge: Color,
    pub assistant_badge: Color,
    pub tool_accent: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub code_bg: Color,
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
    pub shimmer_peak: Color,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TomlTheme {
    name: String,
    bg: String,
    surface: String,
    surface_elevated: String,
    #[serde(default)]
    surface_active: Option<String>,
    border: String,
    border_focus: String,
    text: String,
    text_muted: String,
    accent: String,
    accent_secondary: String,
    user_badge: String,
    assistant_badge: String,
    tool_accent: String,
    success: String,
    warning: String,
    danger: String,
    code_bg: String,
    #[serde(default)]
    diff_add_bg: Option<String>,
    #[serde(default)]
    diff_del_bg: Option<String>,
    #[serde(default)]
    shimmer_peak: Option<String>,
}

impl Theme {
    /// Selected text in the chat transcript: the canvas colour on the secondary accent,
    /// so custom TOML themes get a matching, readable selection without a new key.
    pub fn selection_style(&self) -> ratatui::style::Style {
        ratatui::style::Style::default()
            .fg(self.bg)
            .bg(self.accent_secondary)
    }

    /// Clean, high-contrast Linear/Vercel Neutral Zinc dark palette (default).
    pub fn neutral() -> Self {
        Self {
            name: "neutral".to_owned(),
            bg: Color::Rgb(9, 9, 11),        // #09090b obsidian canvas
            surface: Color::Rgb(16, 16, 20), // #101014 sidebar & chrome
            surface_elevated: Color::Rgb(24, 24, 29), // #18181d cards & composer
            surface_active: Color::Rgb(34, 34, 42), // #22222a active row / hover
            border: Color::Rgb(39, 39, 47),  // #27272f hairline divider
            border_focus: Color::Rgb(161, 161, 170), // #a1a1aa crisp zinc focus
            text: Color::Rgb(244, 244, 245), // #f4f4f5 primary text
            text_muted: Color::Rgb(113, 113, 122), // #71717a muted secondary
            accent: Color::Rgb(228, 228, 231), // #e4e4e7 monochrome highlight
            accent_secondary: Color::Rgb(125, 179, 255), // #7db3ff surgical steel-blue
            user_badge: Color::Rgb(228, 228, 231),
            assistant_badge: Color::Rgb(161, 161, 170),
            tool_accent: Color::Rgb(234, 179, 8), // #eab308 restrained amber
            success: Color::Rgb(74, 222, 128),    // #4ade80 live / added
            warning: Color::Rgb(251, 191, 36),    // #fbbf24 caution
            danger: Color::Rgb(248, 113, 113),    // #f87171 error / removed
            code_bg: Color::Rgb(19, 19, 24),      // #131318 tinted code block
            diff_add_bg: Color::Rgb(15, 36, 25),  // #0f2419 diff + tint
            diff_del_bg: Color::Rgb(42, 18, 21),  // #2a1215 diff - tint
            shimmer_peak: Color::Rgb(255, 255, 255), // #ffffff specular peak
        }
    }

    /// Clean, high-contrast Linear/Vercel Neutral light palette.
    pub fn light() -> Self {
        Self {
            name: "light".to_owned(),
            bg: Color::Rgb(255, 255, 255),      // #ffffff pure canvas
            surface: Color::Rgb(248, 248, 250), // #f8f8fa sidebar rail
            surface_elevated: Color::Rgb(241, 241, 244), // #f1f1f4 elevated cards
            surface_active: Color::Rgb(228, 228, 234), // #e4e4ea active selection
            border: Color::Rgb(228, 228, 231),  // #e4e4e7 hairline divider
            border_focus: Color::Rgb(24, 24, 27), // #18181b crisp ink focus
            text: Color::Rgb(24, 24, 27),       // #18181b primary ink
            text_muted: Color::Rgb(113, 113, 122), // #71717a muted zinc
            accent: Color::Rgb(24, 24, 27),     // #18181b monochrome primary
            accent_secondary: Color::Rgb(37, 99, 235), // #2563eb surgical blue
            user_badge: Color::Rgb(24, 24, 27),
            assistant_badge: Color::Rgb(82, 82, 91),
            tool_accent: Color::Rgb(180, 83, 9),
            success: Color::Rgb(21, 128, 61),
            warning: Color::Rgb(180, 83, 9),
            danger: Color::Rgb(220, 38, 38),
            code_bg: Color::Rgb(244, 244, 246),
            diff_add_bg: Color::Rgb(230, 247, 237),
            diff_del_bg: Color::Rgb(253, 234, 234),
            shimmer_peak: Color::Rgb(37, 99, 235), // surgical blue crest on light
        }
    }

    /// OLED pure-black architectural palette (`obsidian`).
    pub fn obsidian() -> Self {
        Self {
            name: "obsidian".to_owned(),
            bg: Color::Rgb(0, 0, 0),                  // #000000 true black
            surface: Color::Rgb(8, 8, 10),            // #08080a hairline rail
            surface_elevated: Color::Rgb(16, 16, 20), // #101014 crisp card
            surface_active: Color::Rgb(28, 28, 34),   // #1c1c22 selection
            border: Color::Rgb(34, 34, 40),           // #222228 divider
            border_focus: Color::Rgb(212, 212, 216),  // #d4d4d8 bright focus
            text: Color::Rgb(250, 250, 250),          // #fafafa primary ink
            text_muted: Color::Rgb(113, 113, 122),
            accent: Color::Rgb(250, 250, 250),
            accent_secondary: Color::Rgb(147, 197, 253), // #93c5fd crisp blue
            user_badge: Color::Rgb(250, 250, 250),
            assistant_badge: Color::Rgb(161, 161, 170),
            tool_accent: Color::Rgb(234, 179, 8),
            success: Color::Rgb(74, 222, 128),
            warning: Color::Rgb(251, 191, 36),
            danger: Color::Rgb(248, 113, 113),
            code_bg: Color::Rgb(10, 10, 12),
            diff_add_bg: Color::Rgb(10, 32, 20),
            diff_del_bg: Color::Rgb(38, 14, 17),
            shimmer_peak: Color::Rgb(255, 255, 255),
        }
    }

    /// Cool Linear-inspired blue-graphite dark palette (`slate`).
    pub fn slate() -> Self {
        Self {
            name: "slate".to_owned(),
            bg: Color::Rgb(11, 14, 20),               // #0b0e14 deep slate
            surface: Color::Rgb(16, 21, 30),          // #10151e rail
            surface_elevated: Color::Rgb(23, 30, 42), // #171e2a cards
            surface_active: Color::Rgb(33, 43, 59),   // #212b3b active
            border: Color::Rgb(39, 50, 68),           // #273244 hairline
            border_focus: Color::Rgb(148, 163, 184),
            text: Color::Rgb(241, 245, 249), // #f1f5f9 slate-100
            text_muted: Color::Rgb(126, 140, 160),
            accent: Color::Rgb(226, 232, 240),
            accent_secondary: Color::Rgb(96, 165, 250), // #60a5fa ice blue
            user_badge: Color::Rgb(226, 232, 240),
            assistant_badge: Color::Rgb(148, 163, 184),
            tool_accent: Color::Rgb(234, 179, 8),
            success: Color::Rgb(52, 211, 153),
            warning: Color::Rgb(251, 191, 36),
            danger: Color::Rgb(248, 113, 113),
            code_bg: Color::Rgb(15, 20, 28),
            diff_add_bg: Color::Rgb(14, 38, 30),
            diff_del_bg: Color::Rgb(44, 18, 26),
            shimmer_peak: Color::Rgb(248, 250, 252),
        }
    }

    /// Muted architectural monochrome-sage dark palette (`forest`).
    pub fn forest() -> Self {
        Self {
            name: "forest".to_owned(),
            bg: Color::Rgb(11, 15, 13),      // #0b0f0d charcoal-pine
            surface: Color::Rgb(16, 22, 19), // #101613 rail
            surface_elevated: Color::Rgb(23, 31, 27), // #171f1b cards
            surface_active: Color::Rgb(33, 44, 38), // #212c26 active
            border: Color::Rgb(40, 52, 46),
            border_focus: Color::Rgb(156, 179, 166),
            text: Color::Rgb(240, 245, 242),
            text_muted: Color::Rgb(125, 145, 134),
            accent: Color::Rgb(226, 236, 230),
            accent_secondary: Color::Rgb(110, 214, 164), // muted sage-mint
            user_badge: Color::Rgb(226, 236, 230),
            assistant_badge: Color::Rgb(156, 179, 166),
            tool_accent: Color::Rgb(234, 179, 8),
            success: Color::Rgb(74, 222, 128),
            warning: Color::Rgb(251, 191, 36),
            danger: Color::Rgb(248, 113, 113),
            code_bg: Color::Rgb(15, 20, 17),
            diff_add_bg: Color::Rgb(15, 42, 28),
            diff_del_bg: Color::Rgb(44, 19, 22),
            shimmer_peak: Color::Rgb(240, 253, 244),
        }
    }

    /// Warm editorial paper light palette (`sand`).
    pub fn sand() -> Self {
        Self {
            name: "sand".to_owned(),
            bg: Color::Rgb(250, 248, 244),      // #faf8f4 warm paper
            surface: Color::Rgb(243, 240, 234), // #f3f0ea stone rail
            surface_elevated: Color::Rgb(235, 231, 223), // #ebe7df warm card
            surface_active: Color::Rgb(224, 219, 209), // #e0dbd1 selection
            border: Color::Rgb(218, 212, 202),
            border_focus: Color::Rgb(41, 37, 36), // #292524 warm charcoal
            text: Color::Rgb(28, 25, 23),         // #1c1917 stone-900
            text_muted: Color::Rgb(120, 113, 108), // #78716c stone-500
            accent: Color::Rgb(41, 37, 36),
            accent_secondary: Color::Rgb(180, 83, 9), // restrained warm amber-ochre
            user_badge: Color::Rgb(28, 25, 23),
            assistant_badge: Color::Rgb(87, 83, 78),
            tool_accent: Color::Rgb(161, 98, 7),
            success: Color::Rgb(21, 128, 61),
            warning: Color::Rgb(180, 83, 9),
            danger: Color::Rgb(185, 28, 28),
            code_bg: Color::Rgb(240, 236, 229),
            diff_add_bg: Color::Rgb(228, 244, 233),
            diff_del_bg: Color::Rgb(250, 232, 230),
            shimmer_peak: Color::Rgb(180, 83, 9),
        }
    }

    /// Ordered list of built-in neutral/architectural theme names.
    pub const BUILTIN_NAMES: &'static [&'static str] =
        &["neutral", "obsidian", "slate", "forest", "light", "sand"];

    /// Returns the next built-in theme name when cycling with `/theme`.
    pub fn next_builtin_name(&self) -> &'static str {
        let idx = Self::BUILTIN_NAMES
            .iter()
            .position(|n| n.eq_ignore_ascii_case(&self.name))
            .map(|i| (i + 1) % Self::BUILTIN_NAMES.len())
            .unwrap_or(0);
        Self::BUILTIN_NAMES[idx]
    }

    /// Returns `true` when the canvas background is perceptually light.
    pub fn is_light(&self) -> bool {
        match self.bg {
            Color::Rgb(r, g, b) => (u16::from(r) + u16::from(g) + u16::from(b)) / 3 >= 128,
            _ => false,
        }
    }

    /// Resolves a theme by built-in name or custom TOML file path.
    pub fn resolve(name_or_path: &str) -> Self {
        let trimmed = name_or_path.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("neutral")
            || trimmed.eq_ignore_ascii_case("dark")
        {
            return Self::neutral();
        }
        if trimmed.eq_ignore_ascii_case("obsidian") || trimmed.eq_ignore_ascii_case("oled") {
            return Self::obsidian();
        }
        if trimmed.eq_ignore_ascii_case("slate") {
            return Self::slate();
        }
        if trimmed.eq_ignore_ascii_case("forest") || trimmed.eq_ignore_ascii_case("sage") {
            return Self::forest();
        }
        if trimmed.eq_ignore_ascii_case("light") {
            return Self::light();
        }
        if trimmed.eq_ignore_ascii_case("sand") || trimmed.eq_ignore_ascii_case("paper") {
            return Self::sand();
        }
        let p = Path::new(trimmed);
        if p.exists()
            && let Ok(loaded) = Self::from_toml_file(p)
        {
            return loaded;
        }
        Self::neutral()
    }

    /// Loads a theme from a TOML file (backwards-compatible with older v0.3/v0.4 TOML themes).
    pub fn from_toml_file(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let parsed: TomlTheme = toml::from_str(&raw).map_err(|e| e.to_string())?;
        let bg = parse_hex(&parsed.bg)?;
        let surface_elevated = parse_hex(&parsed.surface_elevated)?;
        let is_light = matches!(bg, Color::Rgb(r, g, b) if (u16::from(r) + u16::from(g) + u16::from(b)) / 3 >= 128);
        let fallback = if is_light {
            Self::light()
        } else {
            Self::neutral()
        };
        Ok(Self {
            name: parsed.name,
            bg,
            surface: parse_hex(&parsed.surface)?,
            surface_elevated,
            surface_active: match parsed.surface_active {
                Some(ref hex) => parse_hex(hex)?,
                None => fallback.surface_active,
            },
            border: parse_hex(&parsed.border)?,
            border_focus: parse_hex(&parsed.border_focus)?,
            text: parse_hex(&parsed.text)?,
            text_muted: parse_hex(&parsed.text_muted)?,
            accent: parse_hex(&parsed.accent)?,
            accent_secondary: parse_hex(&parsed.accent_secondary)?,
            user_badge: parse_hex(&parsed.user_badge)?,
            assistant_badge: parse_hex(&parsed.assistant_badge)?,
            tool_accent: parse_hex(&parsed.tool_accent)?,
            success: parse_hex(&parsed.success)?,
            warning: parse_hex(&parsed.warning)?,
            danger: parse_hex(&parsed.danger)?,
            code_bg: parse_hex(&parsed.code_bg)?,
            diff_add_bg: match parsed.diff_add_bg {
                Some(ref hex) => parse_hex(hex)?,
                None => fallback.diff_add_bg,
            },
            diff_del_bg: match parsed.diff_del_bg {
                Some(ref hex) => parse_hex(hex)?,
                None => fallback.diff_del_bg,
            },
            shimmer_peak: match parsed.shimmer_peak {
                Some(ref hex) => parse_hex(hex)?,
                None => fallback.shimmer_peak,
            },
        })
    }
}

fn parse_hex(s: &str) -> Result<Color, String> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return Err(format!("invalid hex color `{s}`"));
    }
    let r = u8::from_str_radix(&hex[0..2], 16).map_err(|e| e.to_string())?;
    let g = u8::from_str_radix(&hex[2..4], 16).map_err(|e| e.to_string())?;
    let b = u8::from_str_radix(&hex[4..6], 16).map_err(|e| e.to_string())?;
    Ok(Color::Rgb(r, g, b))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn resolves_neutral_default_and_custom_toml() {
        assert_eq!(Theme::resolve("").name, "neutral");
        assert_eq!(Theme::resolve("neutral").name, "neutral");
        assert_eq!(Theme::resolve("dark").name, "neutral");
        assert_eq!(Theme::resolve("light").name, "light");
        assert_ne!(Theme::light().bg, Theme::neutral().bg);
        assert_eq!(Theme::resolve("nonexistent-theme").name, "neutral");

        let dir = std::env::temp_dir().join(format!("hespa-theme-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("custom.toml");
        std::fs::write(
            &file,
            r##"
name = "slate"
bg = "#101216"
surface = "#161920"
surface_elevated = "#1e222c"
border = "#303644"
border_focus = "#7aa2f7"
text = "#e6eaf2"
text_muted = "#848ea4"
accent = "#7aa2f7"
accent_secondary = "#7dcfff"
user_badge = "#7aa2f7"
assistant_badge = "#7dcfff"
tool_accent = "#e0af68"
success = "#9ece6a"
warning = "#e0af68"
danger = "#f7768e"
code_bg = "#1a1e28"
"##,
        )
        .unwrap();

        let loaded = Theme::resolve(file.to_str().unwrap());
        assert_eq!(loaded.name, "slate");
        assert_eq!(loaded.bg, Color::Rgb(0x10, 0x12, 0x16));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_and_cycles_all_six_builtin_themes() {
        assert_eq!(
            Theme::BUILTIN_NAMES,
            ["neutral", "obsidian", "slate", "forest", "light", "sand"]
        );
        assert_eq!(Theme::resolve("oled").name, "obsidian");
        assert_eq!(Theme::resolve("sage").name, "forest");
        assert_eq!(Theme::resolve("paper").name, "sand");
        assert!(!Theme::obsidian().is_light());
        assert!(!Theme::slate().is_light());
        assert!(!Theme::forest().is_light());
        assert!(Theme::light().is_light());
        assert!(Theme::sand().is_light());

        let mut current = Theme::neutral();
        let mut visited = vec![current.name.clone()];
        for _ in 0..5 {
            let next_name = current.next_builtin_name();
            current = Theme::resolve(next_name);
            visited.push(current.name.clone());
        }
        assert_eq!(visited, Theme::BUILTIN_NAMES);
        assert_eq!(current.next_builtin_name(), "neutral");
    }
}
