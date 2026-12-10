//! Event-hooks and outbound webhook configuration types.

use serde::{Deserialize, Serialize};

/// Default execution timeout (in seconds) for a [`HookAction`].
pub const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 15;

pub(crate) const fn default_hook_timeout_secs() -> u64 {
    DEFAULT_HOOK_TIMEOUT_SECS
}

const fn default_enabled() -> bool {
    true
}

/// Daemon lifecycle event that can trigger a configured [`HookConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    TurnStart,
    TurnEnd,
    ToolPre,
    ToolPost,
    MemoryWrite,
    KanbanDone,
    GoalAchieved,
}

impl HookEvent {
    /// All supported lifecycle hook events.
    pub const ALL: &'static [Self] = &[
        Self::TurnStart,
        Self::TurnEnd,
        Self::ToolPre,
        Self::ToolPost,
        Self::MemoryWrite,
        Self::KanbanDone,
        Self::GoalAchieved,
    ];

    /// Returns the canonical snake_case wire/storage name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TurnStart => "turn_start",
            Self::TurnEnd => "turn_end",
            Self::ToolPre => "tool_pre",
            Self::ToolPost => "tool_post",
            Self::MemoryWrite => "memory_write",
            Self::KanbanDone => "kanban_done",
            Self::GoalAchieved => "goal_achieved",
        }
    }

    /// Parses a hook event name (case-insensitive).
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "turn_start" => Some(Self::TurnStart),
            "turn_end" => Some(Self::TurnEnd),
            "tool_pre" => Some(Self::ToolPre),
            "tool_post" => Some(Self::ToolPost),
            "memory_write" => Some(Self::MemoryWrite),
            "kanban_done" => Some(Self::KanbanDone),
            "goal_achieved" => Some(Self::GoalAchieved),
            _ => None,
        }
    }
}

/// Action executed when a [`HookConfig`] fires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HookAction {
    /// Run a local shell command with event JSON passed on stdin / env.
    Shell {
        command: String,
        #[serde(default = "default_hook_timeout_secs")]
        timeout_secs: u64,
        /// `tool_pre` only: when the hook itself fails (spawn error, timeout, non-zero exit
        /// other than `2`), let the tool call continue instead of denying it (the default).
        /// An explicit deny (`exit 2` or a JSON `deny`/`block` decision) always blocks.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fail_open: bool,
    },
    /// POST signed event JSON to an HTTP(S) webhook URL.
    Webhook {
        url: String,
        /// Optional environment variable holding an HMAC signing secret (never store raw secrets).
        #[serde(default)]
        secret_env: Option<String>,
        #[serde(default = "default_hook_timeout_secs")]
        timeout_secs: u64,
    },
}

/// Persistent event-hook / outbound webhook definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct HookConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub events: Vec<HookEvent>,
    pub action: HookAction,
}
