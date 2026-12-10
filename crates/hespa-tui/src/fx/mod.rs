//! Pure-Rust motion & buffer-FX engine for Hespa TUI.
//!
//! Operates directly on Ratatui `Buffer` cells with zero external dependencies,
//! `unsafe_code = "forbid"`, and adaptive 60 FPS / low-CPU idle pacing.

pub mod easing;
pub mod effects;
pub mod intro;
pub mod jelly;
pub mod logo;

pub use easing::{
    blend_toward, clamp01, ease_in_out_sine, ease_out_cubic, ease_out_expo, lerp_color,
};
pub use effects::{apply_backdrop_scrim, apply_diagonal_sweep, apply_shimmer_band, pulse_color};
pub use intro::{INTRO_TOTAL_MS, IntroContext, IntroState, render_intro_overlay};
pub use jelly::{JellyFrame, render_jelly};
pub use logo::{ColorCaps, LogoLayout, LogoPalette};

/// Duration of a full-canvas workspace view reveal sweep in milliseconds.
pub const VIEW_SWEEP_MS: u64 = 150;

/// Duration of a floating dialog backdrop scrim fade-in in milliseconds.
pub const MODAL_SCRIM_MS: u64 = 110;

/// Active timed transition (progresses from `0` to `duration_ms`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedTransition {
    pub elapsed_ms: u64,
    pub duration_ms: u64,
}

impl TimedTransition {
    pub const fn new(duration_ms: u64) -> Self {
        Self {
            elapsed_ms: 0,
            duration_ms,
        }
    }

    pub fn advance(&mut self, dt_ms: u64) -> bool {
        self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
        self.elapsed_ms >= self.duration_ms
    }

    pub fn progress(&self) -> f32 {
        if self.duration_ms == 0 {
            return 1.0;
        }
        clamp01(self.elapsed_ms as f32 / self.duration_ms as f32)
    }
}

/// Complete client-side animation & motion state attached to `AppState`.
#[derive(Debug, Clone)]
pub struct MotionState {
    pub animations_enabled: bool,
    pub clock_ms: u64,
    pub intro: Option<IntroState>,
    pub view_sweep: Option<TimedTransition>,
    pub modal_scrim: Option<TimedTransition>,
}

impl Default for MotionState {
    fn default() -> Self {
        Self {
            animations_enabled: true,
            clock_ms: 0,
            intro: None,
            view_sweep: None,
            modal_scrim: None,
        }
    }
}

impl MotionState {
    pub fn new(animations_enabled: bool) -> Self {
        Self {
            animations_enabled,
            ..Self::default()
        }
    }

    /// Starts (or replays) the 4-phase `HESPA` startup intro sequence.
    pub fn start_intro(&mut self) {
        if self.animations_enabled {
            self.intro = Some(IntroState::new());
        }
    }

    /// Immediately ends the intro sequence if active; returns `true` if it was running.
    pub fn skip_intro(&mut self) -> bool {
        self.intro.take().is_some()
    }

    /// Triggers a crisp 150ms diagonal reveal on the main workspace canvas.
    pub fn trigger_view_sweep(&mut self) {
        if self.animations_enabled {
            self.view_sweep = Some(TimedTransition::new(VIEW_SWEEP_MS));
        }
    }

    /// Triggers a crisp 110ms backdrop scrim fade-in for floating dialogs.
    pub fn trigger_modal_scrim(&mut self) {
        if self.animations_enabled {
            self.modal_scrim = Some(TimedTransition::new(MODAL_SCRIM_MS));
        }
    }

    /// Advances all active animations deterministically by `dt_ms`.
    pub fn advance(&mut self, dt_ms: u64) {
        self.clock_ms = self.clock_ms.wrapping_add(dt_ms);
        if let Some(intro) = &mut self.intro
            && intro.advance(dt_ms)
        {
            self.intro = None;
        }
        if let Some(sweep) = &mut self.view_sweep
            && sweep.advance(dt_ms)
        {
            self.view_sweep = None;
        }
        if let Some(scrim) = &mut self.modal_scrim
            && scrim.advance(dt_ms)
        {
            self.modal_scrim = None;
        }
    }

    /// Returns the active dialog scrim fade progress (`1.0` once settled).
    pub fn scrim_progress(&self) -> f32 {
        if !self.animations_enabled {
            return 1.0;
        }
        self.modal_scrim
            .as_ref()
            .map_or(1.0, TimedTransition::progress)
    }

    /// Returns `true` when 60 FPS frame pacing (16ms) should be used instead of low-CPU idle.
    pub fn needs_high_fps(&self, is_streaming_or_running: bool) -> bool {
        if !self.animations_enabled {
            return false;
        }
        self.intro.is_some()
            || self.view_sweep.is_some()
            || self.modal_scrim.is_some()
            || is_streaming_or_running
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    use super::*;
    use crate::theme::Theme;

    #[test]
    fn easing_curves_hit_exact_endpoints() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5);
        assert_eq!(ease_out_expo(0.0), 0.0);
        assert_eq!(ease_out_expo(1.0), 1.0);
        assert_eq!(ease_in_out_sine(0.0), 0.0);
        assert!((ease_in_out_sine(1.0) - 1.0).abs() < 0.001);
    }

    #[test]
    fn color_lerp_and_scrim_dim_buffer_cells() {
        let dark = Theme::neutral();
        let mid = lerp_color(Color::Rgb(0, 0, 0), Color::Rgb(100, 200, 50), 0.5);
        assert_eq!(mid, Color::Rgb(50, 100, 25));

        let backend = TestBackend::new(20, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                if let Some(cell) = f.buffer_mut().cell_mut((2, 2)) {
                    cell.set_symbol("X");
                    cell.set_fg(Color::Rgb(240, 240, 240));
                    cell.set_bg(Color::Rgb(30, 30, 36));
                }
                apply_backdrop_scrim(f.buffer_mut(), area, dark.bg, 1.0);
            })
            .unwrap();
        let cell = terminal.backend().buffer().cell((2, 2)).unwrap();
        match cell.fg {
            Color::Rgb(r, _, _) => assert!(r < 140, "expected dimmed fg, got {r}"),
            other => panic!("expected Rgb fg, got {other:?}"),
        }
    }

    #[test]
    fn intro_progresses_through_four_phases_and_completes() {
        let theme = Theme::neutral();
        let ctx = IntroContext {
            version: "0.4.0".to_owned(),
            host_name: "local".to_owned(),
            connected: true,
            demo_mode: true,
            engines: vec![("claude".to_owned(), true), ("codex".to_owned(), true)],
            sidebar_width: 30,
            color_caps: ColorCaps::TrueColor,
        };
        let mut motion = MotionState::new(true);
        motion.start_intro();
        assert!(motion.needs_high_fps(false));

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();

        // Phase 1 (dot grid) -> Phase 2 (wordmark) -> Phase 3 (hero hold + shimmer at 1500ms)
        for dt in [200_u64, 650, 650] {
            motion.advance(dt);
            let intro = motion.intro.as_ref().unwrap();
            terminal
                .draw(|f| {
                    let area = f.area();
                    render_intro_overlay(f.buffer_mut(), area, intro, &theme, &ctx);
                })
                .unwrap();
        }
        let buf = terminal.backend().buffer();
        let mut all_text = String::new();
        for y in 0..30 {
            for x in 0..100 {
                all_text.push_str(buf[(x, y)].symbol());
            }
        }
        assert!(
            all_text.contains("██") && all_text.contains("demo workspace"),
            "Phase 3 intro should display sculpted monolith and readiness status"
        );

        // Phase 4 (morph at 2450ms) then complete cleanly past 2800ms.
        motion.advance(950);
        assert!(motion.intro.is_some());
        motion.advance(500);
        assert!(motion.intro.is_none());
        assert!(!motion.needs_high_fps(false));
    }

    #[test]
    fn skip_intro_terminates_immediately() {
        let mut motion = MotionState::new(true);
        motion.start_intro();
        assert!(motion.skip_intro());
        assert!(motion.intro.is_none());
        assert!(!motion.skip_intro());
    }

    #[test]
    fn light_theme_scrim_applies_dark_translucent_veil_not_whitewash() {
        let light = Theme::light();
        assert!(light.is_light());
        assert_eq!(light.shimmer_peak, light.accent_secondary);

        let backend = TestBackend::new(20, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                if let Some(cell) = f.buffer_mut().cell_mut((2, 2)) {
                    cell.set_symbol("A");
                    cell.set_fg(Color::Rgb(24, 24, 27));
                    cell.set_bg(Color::Rgb(255, 255, 255));
                }
                apply_backdrop_scrim(f.buffer_mut(), area, light.bg, 1.0);
            })
            .unwrap();
        let cell = terminal.backend().buffer().cell((2, 2)).unwrap();
        // Background should be darkened gently (~204), NOT washed to pure white (255).
        match cell.bg {
            Color::Rgb(r, g, b) => {
                assert!(
                    r < 225 && r > 180,
                    "expected gentle dark veil on light bg, got ({r},{g},{b})"
                );
            }
            other => panic!("expected Rgb bg, got {other:?}"),
        }
    }
}
