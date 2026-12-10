//! Renders demo-mode TUI views to SVG for the README (`docs/assets/tui-*.svg`).
//!
//! The README screenshots come from the same `TestBackend` buffers the render tests use,
//! so they need no terminal recorder. Regenerate them after visible TUI changes with:
//!
//! ```sh
//! HESPA_TUI_SCREENSHOTS=docs/assets cargo test -p hespa-tui readme_screenshots -- --ignored
//! ```
//!
//! The path is relative to the workspace root.

use std::fmt::Write as _;
use std::path::PathBuf;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::draw;
use crate::app::{AppState, Modal};
use crate::theme::Theme;

const CELL_W: f32 = 8.4;
const CELL_H: f32 = 18.0;
const FONT_SIZE: f32 = 14.0;
const PAD: f32 = 14.0;

/// xterm's 16-colour palette, used for the few named colours that are not theme RGB values.
fn ansi(idx: u8) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    if let Some(c) = BASE.get(usize::from(idx)) {
        return *c;
    }
    if idx >= 232 {
        let v = 8 + (idx - 232) * 10;
        return (v, v, v);
    }
    let i = idx - 16;
    let step = |n: u8| if n == 0 { 0 } else { 55 + n * 40 };
    (step(i / 36), step((i / 6) % 6), step(i % 6))
}

fn hex(color: Color, default: Color) -> String {
    let (r, g, b) = match color {
        Color::Reset => return hex(default, Color::Rgb(0, 0, 0)),
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(i) => ansi(i),
        Color::Black => ansi(0),
        Color::Red => ansi(1),
        Color::Green => ansi(2),
        Color::Yellow => ansi(3),
        Color::Blue => ansi(4),
        Color::Magenta => ansi(5),
        Color::Cyan => ansi(6),
        Color::Gray => ansi(7),
        Color::DarkGray => ansi(8),
        Color::LightRed => ansi(9),
        Color::LightGreen => ansi(10),
        Color::LightYellow => ansi(11),
        Color::LightBlue => ansi(12),
        Color::LightMagenta => ansi(13),
        Color::LightCyan => ansi(14),
        Color::White => ansi(15),
    };
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Converts a rendered buffer to a self-contained SVG: one background rect per run of equal
/// background colour, one `<text>` per run of equal foreground style, each stretched to its
/// exact cell width so the grid stays aligned whatever monospace font the viewer has.
fn buffer_to_svg(buffer: &Buffer, theme: &Theme) -> String {
    let area = buffer.area;
    let width = f32::from(area.width) * CELL_W + 2.0 * PAD;
    let height = f32::from(area.height) * CELL_H + 2.0 * PAD;
    let canvas = hex(theme.bg, Color::Rgb(0, 0, 0));
    let mut out = String::new();
    let _ = write!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}" font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, 'DejaVu Sans Mono', monospace" font-size="{FONT_SIZE}">"#
    );
    let _ = write!(
        out,
        r#"<rect width="{width}" height="{height}" rx="10" fill="{canvas}" stroke="{}"/>"#,
        hex(theme.border, Color::Rgb(0, 0, 0))
    );
    let _ = write!(out, r#"<g transform="translate({PAD} {PAD})">"#);
    for y in 0..area.height {
        let top = f32::from(y) * CELL_H;
        // Backgrounds.
        let mut x = 0;
        while x < area.width {
            let bg = cell_colors(buffer, x, y, theme).1;
            let start = x;
            while x < area.width && cell_colors(buffer, x, y, theme).1 == bg {
                x += 1;
            }
            if bg != canvas {
                let _ = write!(
                    out,
                    r#"<rect x="{:.1}" y="{top:.1}" width="{:.1}" height="{CELL_H}" fill="{bg}"/>"#,
                    f32::from(start) * CELL_W,
                    f32::from(x - start) * CELL_W + 0.4,
                );
            }
        }
        // Text.
        let mut x = 0;
        while x < area.width {
            let style = text_style(buffer, x, y, theme);
            let start = x;
            let mut text = String::new();
            while x < area.width && text_style(buffer, x, y, theme) == style {
                text.push_str(buffer[(x, y)].symbol());
                x += 1;
            }
            if text.trim().is_empty() {
                continue;
            }
            let (fg, weight, italic, dim) = style;
            let mut attrs = format!(r#" fill="{fg}""#);
            if weight {
                attrs.push_str(r#" font-weight="600""#);
            }
            if italic {
                attrs.push_str(r#" font-style="italic""#);
            }
            if dim {
                attrs.push_str(r#" opacity="0.6""#);
            }
            let _ = write!(
                out,
                r#"<text x="{:.1}" y="{:.1}" textLength="{:.1}" lengthAdjust="spacingAndGlyphs" xml:space="preserve"{attrs}>{}</text>"#,
                f32::from(start) * CELL_W,
                top + CELL_H * 0.75,
                f32::from(x - start) * CELL_W,
                escape(&text),
            );
        }
    }
    out.push_str("</g></svg>\n");
    out
}

/// Effective (fg, bg) of a cell after `REVERSED`.
fn cell_colors(buffer: &Buffer, x: u16, y: u16, theme: &Theme) -> (String, String) {
    let cell = &buffer[(x, y)];
    let fg = hex(cell.fg, theme.text);
    let bg = hex(cell.bg, theme.bg);
    if cell.modifier.contains(Modifier::REVERSED) {
        (bg, fg)
    } else {
        (fg, bg)
    }
}

fn text_style(buffer: &Buffer, x: u16, y: u16, theme: &Theme) -> (String, bool, bool, bool) {
    let m = buffer[(x, y)].modifier;
    (
        cell_colors(buffer, x, y, theme).0,
        m.contains(Modifier::BOLD),
        m.contains(Modifier::ITALIC),
        m.contains(Modifier::DIM),
    )
}

fn render(width: u16, height: u16, state: &AppState) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| draw(f, state)).unwrap();
    buffer_to_svg(terminal.backend().buffer(), &state.theme)
}

fn demo_state() -> AppState {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    state
}

#[test]
fn svg_keeps_the_cell_grid_and_escapes_text() {
    let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 4, 1));
    buffer[(0, 0)].set_symbol("<").set_fg(Color::Rgb(255, 0, 0));
    buffer[(1, 0)].set_symbol("&").set_fg(Color::Rgb(255, 0, 0));
    buffer[(2, 0)]
        .set_symbol("x")
        .set_bg(Color::Indexed(232))
        .set_style(ratatui::style::Style::default().add_modifier(Modifier::BOLD));
    let svg = buffer_to_svg(&buffer, &Theme::neutral());
    assert!(svg.starts_with("<svg "));
    assert!(svg.contains(r##"fill="#ff0000">&lt;&amp;</text>"##));
    assert!(svg.contains(r#"textLength="16.8""#), "two cells wide");
    assert!(svg.contains(r#"font-weight="600""#));
    assert!(
        svg.contains(r##"fill="#080808""##),
        "indexed grey background"
    );
    assert!(svg.trim_end().ends_with("</svg>"));
}

/// Writes the README screenshots. Ignored by default; see the module docs.
#[test]
#[ignore = "writes docs/assets/tui-*.svg; run explicitly to refresh README screenshots"]
fn readme_screenshots() {
    let Some(dir) = std::env::var_os("HESPA_TUI_SCREENSHOTS") else {
        return;
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = root.join(dir);
    std::fs::create_dir_all(&dir).unwrap();

    let state = demo_state();
    std::fs::write(dir.join("tui-chat.svg"), render(132, 38, &state)).unwrap();

    let mut state = demo_state();
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    std::fs::write(dir.join("tui-needs-you.svg"), render(132, 38, &state)).unwrap();
}
