//! Pure-Rust easing curves and perceptual-friendly RGB color blending helpers.

use ratatui::style::Color;

/// Clamps `t` to `[0.0, 1.0]`.
#[inline]
pub fn clamp01(t: f32) -> f32 {
    t.clamp(0.0, 1.0)
}

/// Smooth cubic ease-out: fast start, refined architectural deceleration.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - clamp01(t);
    1.0 - x * x * x
}

/// Snappy exponential ease-out for view sweeps and modal reveals.
#[inline]
pub fn ease_out_expo(t: f32) -> f32 {
    let x = clamp01(t);
    if x >= 1.0 {
        1.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * x)
    }
}

/// Smooth sine in-out for breathing dots and specular shimmer bands.
#[inline]
pub fn ease_in_out_sine(t: f32) -> f32 {
    let x = clamp01(t);
    0.5 * (1.0 - (std::f32::consts::PI * x).cos())
}

/// Extracts `(r, g, b)` from a `ratatui::style::Color`, falling back to `default_rgb`.
#[inline]
pub fn color_to_rgb(c: Color, default_rgb: (u8, u8, u8)) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (9, 9, 11),
        Color::White => (244, 244, 245),
        Color::Gray => (161, 161, 170),
        Color::DarkGray => (82, 82, 91),
        Color::Red | Color::LightRed => (248, 113, 113),
        Color::Green | Color::LightGreen => (74, 222, 128),
        Color::Yellow | Color::LightYellow => (251, 191, 36),
        Color::Blue | Color::LightBlue => (125, 179, 255),
        Color::Cyan | Color::LightCyan => (103, 232, 249),
        Color::Magenta | Color::LightMagenta => (192, 132, 252),
        _ => default_rgb,
    }
}

/// Linearly interpolates a single `u8` channel with rounding.
#[inline]
pub fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let k = clamp01(t);
    let v = f32::from(a) + (f32::from(b) - f32::from(a)) * k;
    v.round().clamp(0.0, 255.0) as u8
}

/// Interpolates between two `Color` values (`t = 0.0` => `from`, `t = 1.0` => `to`).
#[inline]
pub fn lerp_color(from: Color, to: Color, t: f32) -> Color {
    let k = clamp01(t);
    if k <= 0.001 {
        return from;
    }
    if k >= 0.999 {
        return to;
    }
    let (r1, g1, b1) = color_to_rgb(from, (16, 16, 20));
    let (r2, g2, b2) = color_to_rgb(to, (244, 244, 245));
    Color::Rgb(lerp_u8(r1, r2, k), lerp_u8(g1, g2, k), lerp_u8(b1, b2, k))
}

/// Smoothly blends `color` toward `target` by `amount` (`0.0` unchanged, `1.0` equals `target`).
#[inline]
pub fn blend_toward(color: Color, target: Color, amount: f32) -> Color {
    lerp_color(color, target, amount)
}
