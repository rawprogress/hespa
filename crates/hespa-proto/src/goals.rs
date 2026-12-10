//! Goal-driven Ralph-loop (`/goal`) and recurring session loop (`/loop`) types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default maximum autonomous turns for a [`SessionGoal`].
pub const DEFAULT_GOAL_MAX_TURNS: u32 = 20;

/// Default maximum ticks for a [`SessionLoop`].
pub const DEFAULT_LOOP_MAX_TICKS: u32 = 50;

pub(crate) const fn default_goal_max_turns() -> u32 {
    DEFAULT_GOAL_MAX_TURNS
}

pub(crate) const fn default_loop_max_ticks() -> u32 {
    DEFAULT_LOOP_MAX_TICKS
}

/// Lifecycle state of a session-scoped autonomous [`SessionGoal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    #[default]
    Active,
    Paused,
    Achieved,
    Failed,
    Cancelled,
}

impl GoalStatus {
    /// Returns the canonical snake_case wire/storage name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Achieved => "achieved",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Parses a status name (case-insensitive), falling back to [`Self::Active`].
    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "paused" => Self::Paused,
            "achieved" => Self::Achieved,
            "failed" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Active,
        }
    }

    /// Returns `true` if the goal has reached a terminal state.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Achieved | Self::Failed | Self::Cancelled)
    }
}

/// Structured acceptance contract attached to a [`SessionGoal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct GoalContract {
    /// How completion should be verified (e.g. test command or acceptance check).
    #[serde(default)]
    pub verification: Option<String>,
    /// Hard technical or stylistic constraints the agent must respect.
    #[serde(default)]
    pub constraints: Option<String>,
    /// Files, systems, or actions that are explicitly out of bounds.
    #[serde(default)]
    pub boundaries: Option<String>,
    /// Explicit stop condition signaling the goal is achieved or should halt.
    #[serde(default)]
    pub stop_when: Option<String>,
}

impl GoalContract {
    /// Returns `true` when all contract clauses are unset.
    pub const fn is_empty(&self) -> bool {
        self.verification.is_none()
            && self.constraints.is_none()
            && self.boundaries.is_none()
            && self.stop_when.is_none()
    }
}

impl SessionGoal {
    /// Every gate of this goal: `quality_gates` as turn-stage gates with the default
    /// timeout, followed by `staged_gates` (duplicates of a plain gate are skipped).
    pub fn all_gates(&self) -> Vec<crate::QualityGate> {
        let mut out: Vec<crate::QualityGate> = self
            .quality_gates
            .iter()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .map(crate::QualityGate::turn)
            .collect();
        for gate in &self.staged_gates {
            if gate.cmd.trim().is_empty() || out.iter().any(|g| g.cmd == gate.cmd) {
                continue;
            }
            out.push(gate.clone());
        }
        out
    }

    /// Whether the goal has any shell quality gate.
    pub fn has_gates(&self) -> bool {
        self.quality_gates.iter().any(|c| !c.trim().is_empty())
            || self.staged_gates.iter().any(|g| !g.cmd.trim().is_empty())
    }
}

/// Persistent Ralph-loop goal state bound to a single session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SessionGoal {
    pub id: Uuid,
    pub session_id: Uuid,
    pub objective: String,
    #[serde(default)]
    pub contract: GoalContract,
    #[serde(default)]
    pub subgoals: Vec<String>,
    #[serde(default)]
    pub quality_gates: Vec<String>,
    /// Gates with a stage or timeout (`.hespa.toml` `[[gates]]`), run in addition to
    /// `quality_gates` (which are turn-stage gates with the default timeout).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_gates: Vec<crate::QualityGate>,
    #[serde(default = "default_goal_max_turns")]
    pub max_turns: u32,
    #[serde(default)]
    pub turns_used: u32,
    #[serde(default)]
    pub status: GoalStatus,
    #[serde(default)]
    pub last_gate_summary: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Control action targeting an existing session's [`SessionGoal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoalActionKind {
    Status,
    Pause,
    Resume,
    Clear,
    AddSubgoal { text: String },
    RemoveSubgoal { index: usize },
    AddGate { command: String },
    RemoveGate { index: usize },
    ClearGates,
}

/// Lifecycle state of a recurring [`SessionLoop`] (`/loop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum LoopStatus {
    #[default]
    Active,
    Paused,
    Completed,
    Stopped,
}

impl LoopStatus {
    /// Returns the canonical snake_case wire/storage name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Stopped => "stopped",
        }
    }

    /// Parses a loop status name (case-insensitive), falling back to [`Self::Active`].
    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            "stopped" => Self::Stopped,
            _ => Self::Active,
        }
    }

    /// Returns `true` if the loop will no longer fire.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Stopped)
    }
}

/// Persistent recurring prompt loop attached to a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct SessionLoop {
    pub id: Uuid,
    pub session_id: Uuid,
    pub prompt: String,
    /// Fixed interval in seconds, or `None` for adaptive backoff.
    #[serde(default)]
    pub interval_secs: Option<u64>,
    #[serde(default)]
    pub current_delay_secs: u64,
    #[serde(default = "default_loop_max_ticks")]
    pub max_ticks: u32,
    #[serde(default)]
    pub ticks_fired: u32,
    pub next_run_at: DateTime<Utc>,
    #[serde(default)]
    pub status: LoopStatus,
    #[serde(default)]
    pub last_reply_hash: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Control action targeting a session's [`SessionLoop`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
#[serde(rename_all = "snake_case")]
pub enum LoopActionKind {
    Status,
    Pause,
    Resume,
    Stop,
}

impl LoopActionKind {
    /// Returns the canonical snake_case wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Stop => "stop",
        }
    }
}
