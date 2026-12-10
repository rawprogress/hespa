//! Autonomous-run resilience types: `[autopilot]` config, parked sessions (rate-limit
//! sit-out) and staged shell quality gates.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Default timeout of one shell quality gate, in seconds.
pub const DEFAULT_GATE_TIMEOUT_SECS: u64 = 60;

/// `[autopilot]` section of `config.toml`: how unattended runs (Kanban tasks, goals,
/// jobs, loops) survive restarts, rate limits and stalled turns. None of these settings
/// limit how much work runs; they only decide how interruptions are recovered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AutopilotConfig {
    /// After a daemon restart, send running Kanban tasks and active goals a continuation
    /// prompt instead of blocking them (default `true`).
    #[serde(default = "default_true")]
    pub resume_after_restart: bool,
    /// Consecutive restart resumes of one session before its task is blocked instead
    /// (guards against a turn that crashes the daemon every time; default `3`).
    #[serde(default = "default_max_restart_resumes")]
    pub max_restart_resumes: u32,
    /// Park unattended work that hits an engine rate/usage limit until the limit resets,
    /// then continue automatically, without consuming Kanban retries or goal turns
    /// (default `true`).
    #[serde(default = "default_true")]
    pub sit_out_rate_limits: bool,
    /// Wait used when an engine reports a limit without a reset time (default `15`).
    #[serde(default = "default_rate_limit_fallback_minutes")]
    pub rate_limit_fallback_minutes: u32,
    /// Upper bound of the random delay added after a reported reset, so parked sessions
    /// do not all resume in the same second (default `90`).
    #[serde(default = "default_rate_limit_jitter_secs")]
    pub rate_limit_jitter_secs: u32,
    /// Interrupt an autonomous turn that produced no engine event for this many minutes
    /// and send a continuation prompt (`0` disables the watchdog; default `20`).
    #[serde(default = "default_turn_stall_minutes")]
    pub turn_stall_minutes: u32,
    /// Also watch interactive turns started by a person (default `false`).
    #[serde(default)]
    pub watchdog_interactive: bool,
    /// Consecutive stalls of one session that are retried before the run is escalated
    /// to the inbox (task blocked, goal paused; default `2`).
    #[serde(default = "default_max_stall_retries")]
    pub max_stall_retries: u32,
    /// First port of the per-worktree port blocks (default `20000`).
    #[serde(default = "default_worktree_port_base")]
    pub worktree_port_base: u16,
    /// Ports reserved for each worktree (default `10`).
    #[serde(default = "default_worktree_port_block")]
    pub worktree_port_block: u16,
    /// Per-bot overrides, keyed by bot name (`[autopilot.bots.<name>]`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bots: BTreeMap<String, AutopilotBotOverride>,
}

impl Default for AutopilotConfig {
    fn default() -> Self {
        Self {
            resume_after_restart: true,
            max_restart_resumes: default_max_restart_resumes(),
            sit_out_rate_limits: true,
            rate_limit_fallback_minutes: default_rate_limit_fallback_minutes(),
            rate_limit_jitter_secs: default_rate_limit_jitter_secs(),
            turn_stall_minutes: default_turn_stall_minutes(),
            watchdog_interactive: false,
            max_stall_retries: default_max_stall_retries(),
            worktree_port_base: default_worktree_port_base(),
            worktree_port_block: default_worktree_port_block(),
            bots: BTreeMap::new(),
        }
    }
}

impl AutopilotConfig {
    /// Stall timeout in minutes for `bot_name` (`0` = watchdog off).
    pub fn stall_minutes_for(&self, bot_name: &str) -> u32 {
        self.bots
            .get(bot_name)
            .and_then(|o| o.turn_stall_minutes)
            .unwrap_or(self.turn_stall_minutes)
    }

    /// Whether the watchdog also covers interactive turns of `bot_name`.
    pub fn watchdog_interactive_for(&self, bot_name: &str) -> bool {
        self.bots
            .get(bot_name)
            .and_then(|o| o.watchdog_interactive)
            .unwrap_or(self.watchdog_interactive)
    }
}

/// `[autopilot.bots.<name>]`: per-bot autopilot overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AutopilotBotOverride {
    /// Stall timeout for this bot's turns (`0` disables the watchdog for it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_stall_minutes: Option<u32>,
    /// Also watch this bot's interactive turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watchdog_interactive: Option<bool>,
}

/// Why a session is parked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ParkKind {
    /// The engine reported a rate/usage limit; resumes after the reset.
    #[default]
    RateLimit,
}

impl ParkKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RateLimit => "rate_limit",
        }
    }

    /// Parses a stored kind name; unknown names map to [`Self::RateLimit`].
    pub fn parse_str(_s: &str) -> Self {
        Self::RateLimit
    }
}

/// An unattended session waiting to continue automatically at `until`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SessionPark {
    #[serde(default)]
    pub kind: ParkKind,
    /// When Hespa sends the continuation prompt.
    pub until: DateTime<Utc>,
    /// Short human-readable cause (e.g. the engine's limit message).
    #[serde(default)]
    pub reason: String,
}

impl SessionPark {
    /// One-line status, e.g. `Waiting for rate limit reset at 14:05`, with `until`
    /// rendered in the caller's local timezone.
    pub fn status_line(&self) -> String {
        let when = self.until_label();
        match self.kind {
            ParkKind::RateLimit => format!("Waiting for rate limit reset at {when}"),
        }
    }

    /// Compact form for overviews: `waiting until 14:05`.
    pub fn waiting_label(&self) -> String {
        format!("waiting until {}", self.until_label())
    }

    /// `until` as `HH:MM` local time, with the weekday when it is not today.
    pub fn until_label(&self) -> String {
        let local = self.until.with_timezone(&chrono::Local);
        let today = Utc::now().with_timezone(&chrono::Local).date_naive();
        if local.date_naive() == today {
            local.format("%H:%M").to_string()
        } else {
            local.format("%a %H:%M").to_string()
        }
    }
}

/// Why the autopilot stopped an unattended run and handed it to a person (shown in
/// Needs-You until the run continues).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum AutopilotStopKind {
    /// The turn watchdog gave up after repeated stalls.
    Stalled,
    /// Too many consecutive restart resumes.
    ResumeExhausted,
}

impl AutopilotStopKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stalled => "stalled",
            Self::ResumeExhausted => "resume_exhausted",
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "stalled" => Some(Self::Stalled),
            "resume_exhausted" => Some(Self::ResumeExhausted),
            _ => None,
        }
    }
}

/// A stopped unattended run waiting for a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AutopilotStop {
    pub kind: AutopilotStopKind,
    pub detail: String,
    pub at: DateTime<Utc>,
}

/// When a shell quality gate runs.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum GateStage {
    /// After every autonomous turn (fast checks: build, lint, unit tests).
    #[default]
    Turn,
    /// Only when the agent declares the work complete (slow checks: full test suite).
    Final,
}

impl GateStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Final => "final",
        }
    }

    /// Parses `turn` / `final` (case-insensitive); anything else is `Turn`.
    pub fn parse_str(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("final") {
            Self::Final
        } else {
            Self::Turn
        }
    }
}

/// One shell quality gate with its stage and timeout (`.hespa.toml` `[[gates]]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct QualityGate {
    pub cmd: String,
    /// Seconds before the gate is killed and reported as timed out (default 60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub stage: GateStage,
}

impl QualityGate {
    /// A turn-stage gate with the default timeout.
    pub fn turn(cmd: impl Into<String>) -> Self {
        Self {
            cmd: cmd.into(),
            timeout_secs: None,
            stage: GateStage::Turn,
        }
    }

    /// Effective timeout in seconds (at least 1).
    pub fn effective_timeout_secs(&self) -> u64 {
        self.timeout_secs
            .unwrap_or(DEFAULT_GATE_TIMEOUT_SECS)
            .max(1)
    }

    /// Compact label such as `cargo test [final, 900s]`.
    pub fn label(&self) -> String {
        let mut tags = Vec::new();
        if self.stage == GateStage::Final {
            tags.push("final".to_owned());
        }
        if let Some(t) = self.timeout_secs {
            tags.push(format!("{t}s"));
        }
        if tags.is_empty() {
            self.cmd.clone()
        } else {
            format!("{} [{}]", self.cmd, tags.join(", "))
        }
    }
}

const fn default_true() -> bool {
    true
}
const fn default_max_restart_resumes() -> u32 {
    3
}
const fn default_rate_limit_fallback_minutes() -> u32 {
    15
}
const fn default_rate_limit_jitter_secs() -> u32 {
    90
}
const fn default_turn_stall_minutes() -> u32 {
    20
}
const fn default_max_stall_retries() -> u32 {
    2
}
const fn default_worktree_port_base() -> u16 {
    20_000
}
const fn default_worktree_port_block() -> u16 {
    10
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn autopilot_config_defaults_and_bot_overrides() {
        let cfg: AutopilotConfig = toml::from_str(
            r#"
turn_stall_minutes = 30
[bots.reviewer]
turn_stall_minutes = 0
watchdog_interactive = true
"#,
        )
        .unwrap();
        assert!(cfg.resume_after_restart);
        assert!(cfg.sit_out_rate_limits);
        assert_eq!(cfg.stall_minutes_for("coder"), 30);
        assert_eq!(cfg.stall_minutes_for("reviewer"), 0);
        assert!(!cfg.watchdog_interactive_for("coder"));
        assert!(cfg.watchdog_interactive_for("reviewer"));
        assert_eq!(AutopilotConfig::default().worktree_port_base, 20_000);
    }

    #[test]
    fn quality_gate_parsing_and_labels() {
        let gate: QualityGate =
            toml::from_str("cmd = \"cargo test\"\ntimeout_secs = 900\nstage = \"final\"").unwrap();
        assert_eq!(gate.stage, GateStage::Final);
        assert_eq!(gate.effective_timeout_secs(), 900);
        assert_eq!(gate.label(), "cargo test [final, 900s]");
        let plain = QualityGate::turn("cargo check");
        assert_eq!(plain.effective_timeout_secs(), DEFAULT_GATE_TIMEOUT_SECS);
        assert_eq!(plain.label(), "cargo check");
        assert_eq!(GateStage::parse_str("FINAL"), GateStage::Final);
        assert_eq!(GateStage::parse_str("other"), GateStage::Turn);
    }

    #[test]
    fn park_status_line_mentions_reset() {
        let park = SessionPark {
            kind: ParkKind::RateLimit,
            until: Utc::now() + chrono::Duration::minutes(5),
            reason: "usage limit".to_owned(),
        };
        assert!(
            park.status_line()
                .starts_with("Waiting for rate limit reset at ")
        );
        assert_eq!(ParkKind::parse_str("rate_limit"), ParkKind::RateLimit);
    }
}
