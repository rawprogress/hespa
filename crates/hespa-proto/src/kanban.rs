//! Multi-agent Kanban board domain types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

/// Default Kanban board name when omitted by a client.
pub const DEFAULT_KANBAN_BOARD: &str = "default";

/// Default retry ceiling for failed Kanban tasks.
pub const DEFAULT_KANBAN_MAX_RETRIES: u32 = 2;

pub(crate) fn default_kanban_board() -> String {
    DEFAULT_KANBAN_BOARD.to_owned()
}

pub(crate) const fn default_kanban_max_retries() -> u32 {
    DEFAULT_KANBAN_MAX_RETRIES
}

/// Deserializes a three-state patch field (`absent` -> `None`, `null` -> `Some(None)`, `value` -> `Some(Some(v))`).
pub(crate) fn deserialize_double_option<'de, T, D>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Workflow column of a [`KanbanTask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KanbanStatus {
    #[default]
    Todo,
    Ready,
    Running,
    Review,
    Blocked,
    Done,
    Archived,
}

impl KanbanStatus {
    /// All workflow columns in canonical display order.
    pub const ALL: &'static [Self] = &[
        Self::Todo,
        Self::Ready,
        Self::Running,
        Self::Review,
        Self::Blocked,
        Self::Done,
        Self::Archived,
    ];

    /// Returns the canonical snake_case wire/storage name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Review => "review",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Archived => "archived",
        }
    }

    /// Parses a column name (case-insensitive), falling back to [`Self::Todo`].
    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ready" => Self::Ready,
            "running" | "in_progress" => Self::Running,
            "review" => Self::Review,
            "blocked" => Self::Blocked,
            "done" => Self::Done,
            "archived" => Self::Archived,
            _ => Self::Todo,
        }
    }

    /// Returns `true` when the task is still open (not `Done` or `Archived`).
    pub const fn is_open(self) -> bool {
        !matches!(self, Self::Done | Self::Archived)
    }
}

/// Execution workspace strategy for a dispatched [`KanbanTask`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KanbanWorkspaceMode {
    /// Run directly in the assigned bot's configured workspace directory.
    #[default]
    BotCwd,
    /// Allocate an isolated Git worktree for the task's execution session.
    Worktree,
    /// Run inside an explicit filesystem directory.
    Dir { path: String },
}

/// A unit of work tracked on a Hespa multi-agent Kanban board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KanbanTask {
    pub id: Uuid,
    #[serde(default = "default_kanban_board")]
    pub board: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub status: KanbanStatus,
    #[serde(default)]
    pub assignee_bot_id: Option<Uuid>,
    #[serde(default)]
    pub reviewer_bot_id: Option<Uuid>,
    #[serde(default)]
    pub workspace_mode: KanbanWorkspaceMode,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub session_id: Option<Uuid>,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub goal_mode: bool,
    #[serde(default)]
    pub quality_gate_cmd: Option<String>,
    #[serde(default)]
    pub parent_ids: Vec<Uuid>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub retries: u32,
    #[serde(default = "default_kanban_max_retries")]
    pub max_retries: u32,
    #[serde(default)]
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A comment or progress note posted on a [`KanbanTask`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KanbanComment {
    pub id: i64,
    pub task_id: Uuid,
    pub author: String,
    pub body: String,
    pub created_at: DateTime<Utc>,
}
