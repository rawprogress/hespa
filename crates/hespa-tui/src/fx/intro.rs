//! Choreographed 4-phase `HESPA` startup animation morphing seamlessly into the workspace.
//!
//! Phases (~2,800ms total, instant-skip on any keypress or click):
//! 1. `0..400ms` — Architectural dot-grid ignition radiating from center.
//! 2. `260..1050ms` — Sculpted half-block `HESPA` monolith coalesces smoothly from shade cells.
//! 3. `1050..2250ms` — Hero showcase: anodized-silver specular light beam sweeps across the
//!    wordmark followed by a calm hold while daemon & engine readiness lock in.
//! 4. `2250..2800ms` — Silky spatial curtain morph from the sidebar hairline outward, revealing
//!    the live rendered workspace underneath.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::easing::{blend_toward, clamp01, ease_out_cubic, ease_out_expo, lerp_color};
use crate::theme::Theme;

/// Total duration of the startup intro sequence in milliseconds.
pub const INTRO_TOTAL_MS: u64 = 2800;

const PHASE1_END_MS: u64 = 400;
const PHASE2_END_MS: u64 = 1050;
const SHIMMER_END_MS: u64 = 1800;
const PHASE3_END_MS: u64 = 2250;

/// Bespoke 5-row Unicode half-block wordmark for `HESPA` (43 display columns).
const WORDMARK_LARGE: &[&str] = &[
    "██   ██ ███████ ███████ ██████   █████ ",
    "██   ██ ██      ██      ██   ██ ██   ██",
    "███████ █████   ███████ ██████  ███████",
    "██   ██ ██           ██ ██      ██   ██",
    "██   ██ ███████ ███████ ██      ██   ██",
];

/// Compact 3-row wordmark for narrower terminals (`52..72` cols).
const WORDMARK_COMPACT: &[&str] = &[
    "█  █ █▀▀▀ █▀▀▀ █▀▀█ █▀▀█",
    "█▀▀█ █▀▀  ▀▀▀█ █▀▀▀ █▀▀█",
    "▀  ▀ ▀▀▀▀ ▀▀▀▀ ▀    ▀  ▀",
];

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

/// Context displayed subtly beneath the `HESPA` monolith during Phase 3.
#[derive(Debug, Clone)]
pub struct IntroContext {
    pub version: String,
    pub host_name: String,
    pub connected: bool,
    pub demo_mode: bool,
    pub engines: Vec<(String, bool)>,
    pub sidebar_width: u16,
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

    let elapsed = intro.elapsed_ms;
    let morph_t = if elapsed >= PHASE3_END_MS {
        ease_out_expo(
            (elapsed.saturating_sub(PHASE3_END_MS)) as f32
                / (intro.total_ms.saturating_sub(PHASE3_END_MS).max(1)) as f32,
        )
    } else {
        0.0
    };

    // During Phase 4 (morph), reveal the real workspace from the sidebar hairline outward.
    let split_x = if ctx.sidebar_width > 0 && ctx.sidebar_width < clipped.width {
        clipped.x.saturating_add(ctx.sidebar_width)
    } else {
        clipped.x.saturating_add(clipped.width / 2)
    };
    let max_reach = f32::from(clipped.width.max(1));
    let reveal_radius = morph_t * (max_reach * 1.15);

    let cx = f32::from(clipped.x) + f32::from(clipped.width) * 0.5;
    let cy = f32::from(clipped.y) + f32::from(clipped.height) * 0.46;

    // 1. Background obsidian curtain + Phase 1 architectural dot-grid ignition.
    let grid_p = ease_out_cubic(elapsed as f32 / PHASE1_END_MS as f32);
    let max_grid_r = (f32::from(clipped.width) * 0.55).max(16.0);
    let dot_color_base = blend_toward(theme.border, theme.bg, 0.35);

    for y in clipped.y..clipped.y.saturating_add(clipped.height) {
        let dy = (f32::from(y) - cy) * 2.0; // account for ~2:1 terminal cell aspect
        for x in clipped.x..clipped.x.saturating_add(clipped.width) {
            // In Phase 4, cells inside the expanding wipe zone show the live workspace!
            if morph_t > 0.0 {
                let dist_from_split =
                    (f32::from(x) - f32::from(split_x)).abs() + (f32::from(y) - cy).abs() * 0.35;
                if dist_from_split < reveal_radius {
                    // Subtle bright hairline glow right on the morph boundary.
                    let edge_dist = reveal_radius - dist_from_split;
                    if edge_dist < 2.2
                        && let Some(cell) = buf.cell_mut((x, y))
                        && cell.fg != Color::Reset
                    {
                        let glow = (1.0 - edge_dist / 2.2) * 0.45 * (1.0 - morph_t * 0.6);
                        cell.set_fg(lerp_color(cell.fg, theme.shimmer_peak, glow));
                    }
                    continue;
                }
            }

            if let Some(cell) = buf.cell_mut((x, y)) {
                let dx = f32::from(x) - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                let show_dot = (x.wrapping_sub(clipped.x) % 4 == 0)
                    && (y.wrapping_sub(clipped.y) % 2 == 0)
                    && dist <= grid_p * max_grid_r;

                cell.set_style(Style::default().fg(theme.text_muted).bg(theme.bg));
                if show_dot {
                    let ring_fade = 1.0 - clamp01(dist / (max_grid_r * 1.1));
                    let fade_out = 1.0 - morph_t;
                    let c = blend_toward(theme.bg, dot_color_base, ring_fade * fade_out);
                    cell.set_symbol("·");
                    cell.set_fg(c);
                } else {
                    cell.set_symbol(" ");
                }
            }
        }
    }

    // 2. Sculpted `HESPA` Wordmark (Phase 2 coalesce + Phase 3 hero hold & shimmer + Phase 4 fade).
    if elapsed >= 220 && morph_t < 0.90 {
        let wordmark = if clipped.width >= 56 && clipped.height >= 16 {
            WORDMARK_LARGE
        } else if clipped.width >= 32 {
            WORDMARK_COMPACT
        } else {
            &["◆ H E S P A"]
        };

        let wm_height = wordmark.len() as u16;
        let wm_width = wordmark
            .iter()
            .map(|row| UnicodeWidthStr::width(*row) as u16)
            .max()
            .unwrap_or(0);

        // Subtle 1-row damped vertical settle during Phase 2.
        let coalesce_p = clamp01(
            (elapsed.saturating_sub(260)) as f32 / (PHASE2_END_MS.saturating_sub(260)) as f32,
        );
        let settle_offset = if coalesce_p < 0.30 { 1_u16 } else { 0_u16 };
        let start_x = clipped
            .x
            .saturating_add(clipped.width.saturating_sub(wm_width) / 2);
        let start_y = clipped
            .y
            .saturating_add(clipped.height.saturating_sub(wm_height + 4) / 2)
            .saturating_add(settle_offset);

        // Phase 3 diagonal anodized-silver light beam across the wordmark, then crisp hero hold.
        let shimmer_start = PHASE2_END_MS.saturating_sub(60);
        let shimmer_active = elapsed >= shimmer_start && elapsed <= SHIMMER_END_MS;
        let shimmer_p = clamp01(
            (elapsed.saturating_sub(shimmer_start)) as f32
                / (SHIMMER_END_MS.saturating_sub(shimmer_start).max(1)) as f32,
        );
        let shimmer_x = shimmer_p * (f32::from(wm_width) + 20.0) - 10.0;

        let morph_fade = 1.0 - clamp01(morph_t * 1.45);
        let half_w = (f32::from(wm_width) * 0.5).max(1.0);

        for (r_idx, row) in wordmark.iter().enumerate() {
            let y = start_y.saturating_add(r_idx as u16);
            if y >= clipped.y.saturating_add(clipped.height) {
                continue;
            }
            for (c_idx, ch) in row.chars().enumerate() {
                let x = start_x.saturating_add(c_idx as u16);
                if x >= clipped.x.saturating_add(clipped.width) || ch == ' ' {
                    continue;
                }
                if morph_t > 0.0 {
                    let dist_from_split = (f32::from(x) - f32::from(split_x)).abs()
                        + (f32::from(y) - cy).abs() * 0.35;
                    if dist_from_split < reveal_radius {
                        continue;
                    }
                }

                // Center-outward stagger for architectural monolith assembly.
                let dist_center = ((c_idx as f32) - half_w).abs() / half_w;
                let local_p = clamp01((coalesce_p * 1.45) - dist_center * 0.45);
                if local_p <= 0.02 {
                    continue;
                }

                let (glyph, base_fg) = if local_p < 0.72 {
                    let shade_idx = ((local_p / 0.72) * (SHADE_RAMP.len() as f32))
                        .floor()
                        .clamp(0.0, (SHADE_RAMP.len() - 1) as f32)
                        as usize;
                    let c = blend_toward(theme.bg, theme.text_muted, local_p / 0.72);
                    (SHADE_RAMP[shade_idx], c)
                } else {
                    let t_solid = clamp01((local_p - 0.72) / 0.28);
                    // High-contrast vertical gradient: crisp white→zinc on dark, deep ink→accent_secondary crest on light.
                    let row_tint = (r_idx as f32) / (wm_height.max(1) as f32);
                    let target = if theme.is_light() {
                        blend_toward(theme.text, theme.accent_secondary, row_tint * 0.45)
                    } else {
                        blend_toward(theme.text, theme.accent, row_tint * 0.35)
                    };
                    (ch, lerp_color(theme.text_muted, target, t_solid))
                };

                let mut fg = base_fg;
                if shimmer_active {
                    let diag = (c_idx as f32) - (r_idx as f32) * 1.8;
                    let dist = (diag - shimmer_x).abs();
                    if dist < 5.5 {
                        let boost = (1.0 - dist / 5.5).powi(2);
                        let crest = if theme.is_light() {
                            theme.accent_secondary
                        } else {
                            theme.shimmer_peak
                        };
                        fg = lerp_color(fg, crest, boost * 0.92);
                    }
                }
                fg = blend_toward(theme.bg, fg, morph_fade);

                if let Some(cell) = buf.cell_mut((x, y)) {
                    let mut tmp = [0u8; 4];
                    cell.set_symbol(glyph.encode_utf8(&mut tmp));
                    cell.set_style(
                        Style::default()
                            .fg(fg)
                            .bg(theme.bg)
                            .add_modifier(Modifier::BOLD),
                    );
                }
            }
        }

        // 3. Tagline & live readiness strip underneath the monolith.
        let tag_y = start_y.saturating_add(wm_height).saturating_add(1);
        if elapsed >= 620 && tag_y < clipped.y.saturating_add(clipped.height) {
            let tag_p = clamp01((elapsed.saturating_sub(620)) as f32 / 360.0) * morph_fade;
            let tagline = format!("◆  multi-engine agent harness  ·  v{}", ctx.version);
            let fg = blend_toward(theme.bg, theme.text_muted, tag_p);
            draw_centered_str(
                buf,
                clipped,
                tag_y,
                &tagline,
                fg,
                theme.bg,
                Modifier::empty(),
                morph_t,
                split_x,
                cy,
                reveal_radius,
            );
        }

        let status_y = tag_y.saturating_add(2);
        if elapsed >= 960 && status_y < clipped.y.saturating_add(clipped.height) {
            let st_p = clamp01((elapsed.saturating_sub(960)) as f32 / 340.0) * morph_fade;
            let conn_label = if ctx.demo_mode {
                "● demo workspace"
            } else if ctx.connected {
                "● daemon live"
            } else {
                "◌ connecting daemon"
            };
            let engines_summary = if ctx.engines.is_empty() {
                format!("{}  ·  {}", conn_label, ctx.host_name)
            } else {
                let avail: Vec<&str> = ctx
                    .engines
                    .iter()
                    .filter(|(_, ok)| *ok)
                    .map(|(n, _)| n.as_str())
                    .collect();
                if avail.is_empty() {
                    format!("{conn_label}  ·  {}", ctx.host_name)
                } else {
                    format!("{conn_label}  ·  {}", avail.join(" · "))
                }
            };
            let accent = if ctx.connected || ctx.demo_mode {
                theme.success
            } else {
                theme.accent_secondary
            };
            let fg = blend_toward(theme.bg, accent, st_p);
            draw_centered_str(
                buf,
                clipped,
                status_y,
                &engines_summary,
                fg,
                theme.bg,
                Modifier::empty(),
                morph_t,
                split_x,
                cy,
                reveal_radius,
            );
        }

        // Subtle skip hint pinned cleanly near bottom of intro screen.
        let hint_y = clipped.y.saturating_add(clipped.height.saturating_sub(2));
        if hint_y > status_y && elapsed >= 200 {
            let hint_p = clamp01((elapsed.saturating_sub(200)) as f32 / 220.0) * morph_fade * 0.65;
            let fg = blend_toward(theme.bg, theme.text_muted, hint_p);
            draw_centered_str(
                buf,
                clipped,
                hint_y,
                "press any key to skip",
                fg,
                theme.bg,
                Modifier::empty(),
                morph_t,
                split_x,
                cy,
                reveal_radius,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_str(
    buf: &mut Buffer,
    clipped: Rect,
    y: u16,
    text: &str,
    fg: Color,
    bg: Color,
    modifier: Modifier,
    morph_t: f32,
    split_x: u16,
    cy: f32,
    reveal_radius: f32,
) {
    let text_w = UnicodeWidthStr::width(text) as u16;
    if text_w == 0 || text_w > clipped.width {
        return;
    }
    let start_x = clipped
        .x
        .saturating_add(clipped.width.saturating_sub(text_w) / 2);
    let mut cursor_x = start_x;
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
        if cursor_x.saturating_add(cw) > clipped.x.saturating_add(clipped.width) {
            break;
        }
        if morph_t > 0.0 {
            let dist_from_split =
                (f32::from(cursor_x) - f32::from(split_x)).abs() + (f32::from(y) - cy).abs() * 0.35;
            if dist_from_split < reveal_radius {
                cursor_x = cursor_x.saturating_add(cw);
                continue;
            }
        }
        if let Some(cell) = buf.cell_mut((cursor_x, y)) {
            let mut tmp = [0u8; 4];
            cell.set_symbol(ch.encode_utf8(&mut tmp));
            cell.set_style(Style::default().fg(fg).bg(bg).add_modifier(modifier));
        }
        cursor_x = cursor_x.saturating_add(cw);
    }
}
