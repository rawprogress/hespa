//! Procedural Irukandji box-jellyfish logo rendered into terminal quadrant blocks.
//!
//! The jellyfish is defined analytically in a design space where one terminal cell spans
//! `12 x 24` units (the typical 1:2 cell aspect). Every cell is supersampled on a small grid;
//! each of its four quadrants lights up when enough samples are covered, which maps to one of
//! the sixteen Unicode quadrant glyphs (`▘▝▀▖▌▞▛▗▚▐▜▄▙▟█`). A cell carries:
//!
//! - a foreground intensity (`0.0..=1.0`, mean over its covered samples), and
//! - a soft background glow intensity used as a halo via the cell background color.
//!
//! Anatomy: a box-shaped translucent bell with a bright rim and a specular highlight, a faint
//! manubrium with four gastric filaments, four glowing rhopalia near the bell margin, and four
//! corner pedalia trailing long thin tentacles that carry glowing nematocyst beads.
//!
//! The renderer is pure and allocation-light: geometry is resolved per sample *row* first, so
//! a full `140 x 45` intro frame (with a `64 x 30` jellyfish) renders in about half a
//! millisecond in release builds and animates at full frame rate without caching.

use std::f32::consts::PI;

/// Design-space width of a terminal cell.
const CELL_W: f32 = 12.0;
/// Design-space height of a terminal cell.
const CELL_H: f32 = 24.0;
/// Horizontal samples per cell (even: split evenly across the left/right quadrants).
const SAMPLES_X: usize = 6;
/// Vertical samples per cell (even: split evenly across the top/bottom quadrants).
const SAMPLES_Y: usize = 12;
/// Fraction of a quadrant's samples that must be covered for it to light up.
const QUADRANT_THRESHOLD: f32 = 0.40;

/// Quadrant glyphs indexed by bitmask (`TL = 1`, `TR = 2`, `BL = 4`, `BR = 8`).
pub const QUADRANT_GLYPHS: [&str; 16] = [
    " ", "▘", "▝", "▀", "▖", "▌", "▞", "▛", "▗", "▚", "▐", "▜", "▄", "▙", "▟", "█",
];

/// Natural design width (at scale `1.0`) the jellyfish wants including tentacle sway.
const NATURAL_W: f32 = 560.0;
/// Natural design height (at scale `1.0`) for the reference `28`-row rendering.
const NATURAL_H: f32 = 672.0;

/// One rasterized terminal cell of the jellyfish.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct JellyCell {
    /// Quadrant bitmask (`0` = no glyph, only glow).
    pub mask: u8,
    /// Foreground intensity of the lit quadrants (`0.0..=1.0`).
    pub fg: f32,
    /// Background halo intensity (`0.0..=1.0`).
    pub glow: f32,
}

impl JellyCell {
    /// The quadrant glyph for this cell (a space when no quadrant is lit).
    pub fn glyph(&self) -> &'static str {
        QUADRANT_GLYPHS[usize::from(self.mask & 0x0f)]
    }
}

/// A rasterized jellyfish frame of `cols x rows` cells (row-major).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JellyFrame {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<JellyCell>,
}

impl JellyFrame {
    /// Returns the cell at `(col, row)` if inside the frame.
    pub fn cell(&self, col: u16, row: u16) -> Option<&JellyCell> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.cols) + usize::from(col))
    }

    /// Number of cells carrying a visible quadrant glyph.
    pub fn lit_cells(&self) -> usize {
        self.cells.iter().filter(|c| c.mask != 0).count()
    }

    /// Plain-text rendering (glyphs only), mostly useful for tests and debugging.
    pub fn to_plain(&self) -> String {
        let mut out = String::new();
        for row in 0..self.rows {
            let mut line = String::new();
            for col in 0..self.cols {
                if let Some(c) = self.cell(col, row) {
                    line.push_str(c.glyph());
                }
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }
}

/// Picks the design scale so the jellyfish fits a `cols x rows` box.
pub fn fit_scale(cols: u16, rows: u16) -> f32 {
    let sx = f32::from(cols) * CELL_W / NATURAL_W;
    let sy = f32::from(rows) * CELL_H / NATURAL_H;
    sx.min(sy).max(0.05)
}

/// One trailing tentacle (corner pedalium + thin beaded filament).
#[derive(Debug, Clone, Copy)]
struct Tentacle {
    x0: f32,
    sign: f32,
    depth: f32,
    phase: f32,
}

impl Tentacle {
    #[inline]
    fn path(&self, s: f32) -> f32 {
        self.x0 + self.sign * 18.0 * s + 34.0 * s.powf(0.8) * (3.0 * PI * s + self.phase).sin()
    }
}

#[derive(Debug, Clone, Copy)]
struct Bead {
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    value: f32,
}

/// Per-frame geometry shared by all samples.
struct Geometry {
    a: f32,
    dome: f32,
    skirt: f32,
    bot: f32,
    tentacle_len: f32,
    eyes_x: [f32; 4],
    tentacles: [Tentacle; 4],
    beads: Vec<Bead>,
}

impl Geometry {
    fn new(design_h: f32, t: f32) -> Self {
        let pulse = 1.0 + 0.05 * (2.0 * PI * t).sin();
        let a = 165.0 * pulse;
        let dome = 135.0 / pulse;
        let skirt = 115.0 / pulse;
        let bot = dome + skirt;
        let tentacle_len = (design_h - bot - 40.0).max(1.0);
        let specs = [(-0.86, 1.0), (0.86, 1.0), (-0.36, 0.62), (0.36, 0.62)];
        let mut tentacles = [Tentacle {
            x0: 0.0,
            sign: 1.0,
            depth: 1.0,
            phase: 0.0,
        }; 4];
        for (k, (fx, depth)) in specs.iter().enumerate() {
            let x0 = a * fx;
            tentacles[k] = Tentacle {
                x0,
                sign: if x0 < 0.0 { -1.0 } else { 1.0 },
                depth: *depth,
                phase: 1.3 * k as f32 + 2.0 * PI * t,
            };
        }
        let travel = t.rem_euclid(1.0);
        let mut beads = Vec::with_capacity(40);
        for tent in &tentacles {
            for b in 0..10 {
                let sb = (b as f32 + 0.35 + travel) / 10.0;
                if sb > 0.93 {
                    continue;
                }
                let r = 15.0 * (1.0 - 0.40 * sb);
                beads.push(Bead {
                    cx: tent.path(sb),
                    cy: bot + 40.0 + sb * tentacle_len,
                    rx: r,
                    ry: r * 0.85,
                    value: (0.55 + 0.45 * (1.0 - sb)) * tent.depth,
                });
            }
        }
        Self {
            a,
            dome,
            skirt,
            bot,
            tentacle_len,
            eyes_x: [-a * 0.80, -a * 0.30, a * 0.30, a * 0.80],
            tentacles,
            beads,
        }
    }

    /// Bell half-width at height `y` (superellipse dome + slightly tapering skirt).
    #[inline]
    fn half_width(&self, y: f32) -> f32 {
        if y < self.dome {
            let k = ((self.dome - y).max(0.0) / self.dome).powf(2.4);
            self.a * (1.0 - k).clamp(0.0, 1.0).powf(1.0 / 2.4)
        } else {
            let s = ((y - self.dome) / self.skirt).clamp(0.0, 1.0);
            self.a * (1.0 - 0.10 * s.powf(1.5))
        }
    }
}

/// Everything about a sample row that does not depend on `x`.
struct RowCtx<'g> {
    y: f32,
    in_bell_y: bool,
    hw: f32,
    dome_t: f32,
    rim_top: bool,
    velarium: bool,
    manubrium: bool,
    filament_x: Option<[f32; 4]>,
    eye_dy: Option<f32>,
    pedalium_hw: Option<f32>,
    line_x: [Option<(f32, f32)>; 4],
    beads: Vec<&'g Bead>,
}

impl<'g> RowCtx<'g> {
    fn new(g: &'g Geometry, y: f32) -> Self {
        let in_bell_y = (0.0..=g.bot).contains(&y);
        let hw = g.half_width(y);
        let dome_t = (1.0 - y / g.bot).clamp(0.0, 1.0);
        let filament_x = if y > g.dome * 0.75 && y < g.bot - 26.0 {
            let mut xs = [0.0; 4];
            for (i, fx) in [-62.0_f32, -24.0, 24.0, 62.0].iter().enumerate() {
                xs[i] = fx + 6.0 * (y / 22.0 + fx).sin();
            }
            Some(xs)
        } else {
            None
        };
        let eye_dy = {
            let dy = (y - (g.bot - 30.0)) / 12.0;
            (dy.abs() < 1.0).then_some(dy)
        };
        let pedalium_hw = (y > g.bot - 6.0 && y < g.bot + 40.0)
            .then(|| 13.0 - 6.0 * ((y - g.bot + 6.0) / 46.0).clamp(0.0, 1.0));
        let mut line_x = [None; 4];
        if y > g.bot + 36.0 {
            let s = ((y - g.bot - 40.0) / g.tentacle_len).clamp(0.0, 1.0);
            let fade = (1.0 - s).powf(1.2);
            if fade > 0.05 {
                for (i, tent) in g.tentacles.iter().enumerate() {
                    line_x[i] = Some((tent.path(s), (0.12 + 0.30 * fade) * tent.depth));
                }
            }
        }
        let beads = g.beads.iter().filter(|b| (y - b.cy).abs() < b.ry).collect();
        Self {
            y,
            in_bell_y,
            hw,
            dome_t,
            rim_top: y < 12.0,
            velarium: y > g.bot - 7.0,
            manubrium: y > g.dome * 0.55 && y < g.bot - 30.0,
            filament_x,
            eye_dy,
            pedalium_hw,
            line_x,
            beads,
        }
    }

    /// Returns the intensity at design-space `x` when covered.
    #[inline]
    fn sample(&self, g: &Geometry, x: f32) -> Option<f32> {
        let ax = x.abs();
        if self.in_bell_y && ax <= self.hw {
            let rim = ax > self.hw - 13.0 || self.rim_top;
            let mut v = if self.velarium {
                0.45
            } else if rim {
                0.70 + 0.25 * self.dome_t
            } else {
                let rel = ax / self.hw.max(1.0);
                let mut fill = 0.07 + 0.12 * rel * rel * rel + 0.08 * self.dome_t;
                // Specular highlight arc on the upper-left of the dome.
                let hl = ((((x + 35.0) / 80.0).powi(2) + ((self.y - 62.0) / 50.0).powi(2)).sqrt()
                    - 1.0)
                    .abs()
                    < 0.17
                    && x < -18.0
                    && self.y < 70.0;
                if hl {
                    fill = 0.95;
                }
                let organ = (self.manubrium && ax < 10.0)
                    || self
                        .filament_x
                        .is_some_and(|xs| xs.iter().any(|fx| (x - fx).abs() < 5.0));
                if organ {
                    fill = 0.30;
                }
                fill
            };
            if let Some(dy) = self.eye_dy {
                for ex in &g.eyes_x {
                    let dx = (x - ex) / 13.0;
                    if dx * dx + dy * dy < 1.0 {
                        v = 1.0;
                    }
                }
            }
            return Some(v);
        }

        let mut hit: Option<f32> = None;
        let mut raise = |val: f32| {
            hit = Some(hit.map_or(val, |h: f32| h.max(val)));
        };
        if let Some(phw) = self.pedalium_hw {
            for tent in &g.tentacles {
                if (x - tent.x0).abs() < phw {
                    raise(0.70 * tent.depth);
                }
            }
        }
        for (px, val) in self.line_x.iter().flatten() {
            if (x - px).abs() < 4.6 {
                raise(*val);
            }
        }
        for b in &self.beads {
            let dx = (x - b.cx) / b.rx;
            let dy = (self.y - b.cy) / b.ry;
            if dx * dx + dy * dy < 1.0 {
                raise(b.value);
            }
        }
        hit
    }
}

/// Rasterizes the jellyfish into a `cols x rows` cell frame at animation phase `t`
/// (one bell pulse / bead step per unit; any real value is accepted).
pub fn render_jelly(cols: u16, rows: u16, t: f32) -> JellyFrame {
    let n_cells = usize::from(cols) * usize::from(rows);
    let mut cells = vec![JellyCell::default(); n_cells];
    if n_cells == 0 {
        return JellyFrame { cols, rows, cells };
    }
    let sc = fit_scale(cols, rows);
    let w_px = f32::from(cols) * CELL_W;
    let h_px = f32::from(rows) * CELL_H;
    let g = Geometry::new(h_px / sc, t);
    let to_x = |px: f32| (px - w_px * 0.5) / sc;
    let to_y = |py: f32| (py - 30.0 * sc) / sc;

    let ncols = usize::from(cols);
    let half_x = SAMPLES_X / 2;
    let half_y = SAMPLES_Y / 2;
    let quad_n = (half_x * half_y) as f32;
    // Per-cell accumulators for the current cell row.
    let mut counts = vec![[0u16; 4]; ncols];
    let mut sums = vec![0.0f32; ncols];
    let mut hits = vec![0u16; ncols];
    let mut sample_xs = Vec::with_capacity(ncols * SAMPLES_X);
    for c in 0..ncols {
        for sx in 0..SAMPLES_X {
            let px = (c as f32) * CELL_W + (sx as f32 + 0.5) * CELL_W / SAMPLES_X as f32;
            sample_xs.push(to_x(px));
        }
    }

    for row in 0..usize::from(rows) {
        counts.iter_mut().for_each(|q| *q = [0; 4]);
        sums.iter_mut().for_each(|s| *s = 0.0);
        hits.iter_mut().for_each(|h| *h = 0);
        for sy in 0..SAMPLES_Y {
            let py = (row as f32) * CELL_H + (sy as f32 + 0.5) * CELL_H / SAMPLES_Y as f32;
            let ctx = RowCtx::new(&g, to_y(py));
            // Fast reject: rows entirely outside every feature.
            if !ctx.in_bell_y
                && ctx.pedalium_hw.is_none()
                && ctx.line_x.iter().all(Option::is_none)
                && ctx.beads.is_empty()
            {
                continue;
            }
            let qy = if sy < half_y { 0 } else { 2 };
            for (i, x) in sample_xs.iter().enumerate() {
                if let Some(v) = ctx.sample(&g, *x) {
                    let c = i / SAMPLES_X;
                    let qx = usize::from(i % SAMPLES_X >= half_x);
                    counts[c][qy + qx] += 1;
                    sums[c] += v;
                    hits[c] += 1;
                }
            }
        }
        for c in 0..ncols {
            let mut mask = 0u8;
            for (q, bit) in [1u8, 2, 4, 8].iter().enumerate() {
                if f32::from(counts[c][q]) / quad_n >= QUADRANT_THRESHOLD {
                    mask |= bit;
                }
            }
            let fg = if hits[c] > 0 {
                (sums[c] / f32::from(hits[c])).clamp(0.0, 1.0)
            } else {
                0.0
            };
            // Soft halo sampled at the cell center.
            let px = (c as f32 + 0.5) * CELL_W;
            let py = (row as f32 + 0.5) * CELL_H;
            let edge =
                (px.min(w_px - px).min(py * 2.0).min((h_px - py) * 2.0) / 140.0).clamp(0.0, 1.0);
            let gx = to_x(px);
            let gy = (to_y(py) - g.bot * 0.55) * 1.1;
            let r = (gx * gx + gy * gy).sqrt() / 215.0;
            let glow = ((-r.powf(1.6)).exp() * edge * edge).clamp(0.0, 1.0);
            if let Some(cell) = cells.get_mut(row * ncols + c) {
                *cell = JellyCell { mask, fg, glow };
            }
        }
    }
    JellyFrame { cols, rows, cells }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn renders_reference_sizes_with_visible_bell_and_tentacles() {
        for (cols, rows) in [(60, 28), (34, 23), (64, 30), (24, 12), (1, 1), (200, 80)] {
            let f = render_jelly(cols, rows, 0.0);
            assert_eq!(f.cells.len(), usize::from(cols) * usize::from(rows));
            if cols >= 24 {
                assert!(f.lit_cells() > 20, "{cols}x{rows} should draw a jellyfish");
            }
        }
    }

    #[test]
    fn zero_sized_frames_are_empty() {
        assert!(render_jelly(0, 10, 0.3).cells.is_empty());
        assert!(render_jelly(10, 0, 0.3).cells.is_empty());
    }

    #[test]
    fn bell_rim_is_brighter_than_translucent_interior() {
        let f = render_jelly(60, 28, 0.0);
        // Interior: center column a few rows below the top of the bell.
        let center = f.cell(30, 6).unwrap();
        assert_eq!(center.mask, 15, "bell interior is fully covered");
        assert!(
            center.fg < 0.4,
            "interior is translucent, got {}",
            center.fg
        );
        // The brightest lit cell is bright (rim, eyes, beads).
        let max = f.cells.iter().map(|c| c.fg).fold(0.0, f32::max);
        assert!(max > 0.85);
        // Halo peaks near the bell and fades toward the frame edges.
        let corner = f.cell(0, 0).unwrap().glow;
        let mid = f.cell(30, 8).unwrap().glow;
        assert!(mid > 0.5 && corner < 0.05, "mid {mid} corner {corner}");
    }

    #[test]
    fn animation_phase_changes_the_frame_and_wraps_seamlessly() {
        let a = render_jelly(34, 23, 0.0);
        let b = render_jelly(34, 23, 0.37);
        assert_ne!(a, b, "pulse / tentacle wave must animate");
        let c = render_jelly(34, 23, 1.0);
        let d = render_jelly(34, 23, 2.0);
        assert_eq!(c.to_plain(), d.to_plain());
    }

    #[test]
    fn frame_is_horizontally_balanced() {
        let f = render_jelly(60, 28, 0.0);
        let (mut left, mut right) = (0usize, 0usize);
        for row in 0..f.rows {
            for col in 0..f.cols {
                if f.cell(col, row).is_some_and(|c| c.mask != 0) {
                    if col < 30 {
                        left += 1;
                    } else {
                        right += 1;
                    }
                }
            }
        }
        let diff = left.abs_diff(right) as f32 / (left + right) as f32;
        assert!(diff < 0.2, "left {left} right {right}");
    }
}
