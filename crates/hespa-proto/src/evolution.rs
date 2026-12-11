//! Scientific Recursive Self-Improvement (RSI) domain types for Hespa v0.4.
//!
//! Combines two strictly separated, verify-first layers grounded in 2024–2026 research:
//! - **Layer A (Agent & Skill Evolution — ACE + GEPA + Memento-Skills)**:
//!   deterministic friction mining over real execution traces, atomic reflective
//!   mutations (`Skill`, `ContextDelta`, `MemoryFact`) with provenance, outcome
//!   telemetry, Pareto-frontier gating, and automatic regression rollback.
//! - **Layer B (Archive-Based Code & Harness Evolution — DGM + HGM + SICA)**:
//!   isolated Git-worktree + optional sandbox mutations evaluated against an
//!   immutable external `eval_cmd` with anti-reward-hacking `protected_paths`,
//!   Pareto frontier tracking, and Huxley-Gödel Machine Clade Metaproductivity
//!   (`cmp_score`) parent selection.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default maximum evolutionary generations per Layer-B campaign.
pub const DEFAULT_EVOLUTION_MAX_GENERATIONS: u32 = 8;

/// Kind of execution-trace friction mined deterministically from `hespa.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum FrictionKind {
    ToolErrorRecovery,
    GateFailureRecovery,
    RepeatedToolError,
    UserCorrection,
}

impl FrictionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ToolErrorRecovery => "tool_error_recovery",
            Self::GateFailureRecovery => "gate_failure_recovery",
            Self::RepeatedToolError => "repeated_tool_error",
            Self::UserCorrection => "user_correction",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "gate_failure_recovery" => Self::GateFailureRecovery,
            "repeated_tool_error" => Self::RepeatedToolError,
            "user_correction" => Self::UserCorrection,
            _ => Self::ToolErrorRecovery,
        }
    }
}

/// Deterministic friction episode mined from real session execution traces (0 LLM tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct FrictionEpisode {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub session_id: Uuid,
    pub kind: FrictionKind,
    pub fingerprint: String,
    #[serde(default)]
    pub tool_name: Option<String>,
    pub error_summary: String,
    #[serde(default)]
    pub recovery_summary: String,
    pub occurrences: u32,
    pub mined_at: DateTime<Utc>,
    #[serde(default)]
    pub consumed: bool,
}

/// Artifact produced by Layer-A reflective evolution (ACE + Memento-Skills).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionArtifactKind {
    /// Portable `agentskills.io` skill (`SKILL.md`).
    Skill,
    /// Incremental ACE-style project rule delta (never full-file overwrite).
    ContextDelta,
    /// High-salience bi-temporal semantic memory triple (`subject | predicate | object`).
    MemoryFact,
}

impl EvolutionArtifactKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::ContextDelta => "context_delta",
            Self::MemoryFact => "memory_fact",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "context_delta" | "context" | "rule" => Self::ContextDelta,
            "memory_fact" | "memory" | "fact" => Self::MemoryFact,
            _ => Self::Skill,
        }
    }
}

/// Lifecycle state of a Layer-A evolved candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionCandidateStatus {
    #[default]
    Candidate,
    Verified,
    Active,
    Retired,
    Rejected,
}

impl EvolutionCandidateStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Candidate => "candidate",
            Self::Verified => "verified",
            Self::Active => "active",
            Self::Retired => "retired",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "verified" => Self::Verified,
            "active" => Self::Active,
            "retired" => Self::Retired,
            "rejected" => Self::Rejected,
            _ => Self::Candidate,
        }
    }
}

/// GEPA Pareto dominance classification computed from real post-deployment outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ParetoStatus {
    #[default]
    Unmeasured,
    Frontier,
    Dominated,
    Regressed,
}

impl ParetoStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unmeasured => "unmeasured",
            Self::Frontier => "frontier",
            Self::Dominated => "dominated",
            Self::Regressed => "regressed",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "frontier" => Self::Frontier,
            "dominated" => Self::Dominated,
            "regressed" => Self::Regressed,
            _ => Self::Unmeasured,
        }
    }
}

/// Layer-A candidate skill, ACE context delta, or memory triple with full trace provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EvolutionCandidate {
    pub id: Uuid,
    pub bot_id: Uuid,
    #[serde(default)]
    pub parent_candidate_id: Option<Uuid>,
    pub artifact_kind: EvolutionArtifactKind,
    pub title: String,
    pub content: String,
    pub hypothesis: String,
    pub evidence_summary: String,
    #[serde(default)]
    pub source_session_id: Option<Uuid>,
    pub status: EvolutionCandidateStatus,
    pub pareto_status: ParetoStatus,
    /// The library item a `skill` promotion created (a rollback detaches it).
    #[serde(default)]
    pub library_item_id: Option<Uuid>,
    /// The memory fact a `memory_fact` promotion created (`None` when the fact already
    /// existed); a rollback invalidates only that fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub promoted_fact_id: Option<Uuid>,
    pub uses: u32,
    pub clean_turns: u32,
    pub error_turns: u32,
    pub avg_retries: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Status of a Layer-B Darwin/Huxley-Gödel code evolution campaign.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionCampaignStatus {
    #[default]
    Idle,
    Running,
    Paused,
    Completed,
}

impl EvolutionCampaignStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            _ => Self::Idle,
        }
    }
}

/// Status of an archived Layer-B Git-worktree code variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionVariantStatus {
    #[default]
    Pending,
    Running,
    Passed,
    Failed,
    RejectedRewardHack,
    Promoted,
    Discarded,
}

impl EvolutionVariantStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::RejectedRewardHack => "rejected_reward_hack",
            Self::Promoted => "promoted",
            Self::Discarded => "discarded",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "passed" => Self::Passed,
            "failed" => Self::Failed,
            "rejected_reward_hack" => Self::RejectedRewardHack,
            "promoted" => Self::Promoted,
            "discarded" => Self::Discarded,
            _ => Self::Pending,
        }
    }
}

/// Layer-B DGM/HGM/SICA evolutionary campaign targeting any Git repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EvolutionCampaign {
    pub id: Uuid,
    pub name: String,
    pub bot_id: Uuid,
    pub repo_path: String,
    pub objective: String,
    /// Mandatory immutable external evaluator shell command (must exit 0 to pass).
    pub eval_cmd: String,
    /// Relative path prefixes protected against reward hacking (mutations here reject the variant).
    #[serde(default)]
    pub protected_paths: Vec<String>,
    #[serde(default = "default_evolution_max_generations")]
    pub max_generations: u32,
    pub current_generation: u32,
    pub status: EvolutionCampaignStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Specification for creating a new Layer-B evolution campaign.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct CreateEvolutionCampaignSpec {
    pub name: String,
    pub bot_id: Uuid,
    #[serde(default)]
    pub repo_path: Option<String>,
    pub objective: String,
    pub eval_cmd: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub protected_paths: Vec<String>,
    #[serde(default = "default_evolution_max_generations")]
    #[cfg_attr(feature = "ts", ts(as = "Option<u32>", optional))]
    pub max_generations: u32,
}

/// Archived Layer-B code variant backed by an isolated Git worktree and branch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EvolutionVariant {
    pub id: Uuid,
    pub campaign_id: Uuid,
    #[serde(default)]
    pub parent_variant_id: Option<Uuid>,
    pub generation: u32,
    pub branch_name: String,
    pub worktree_path: String,
    #[serde(default)]
    pub commit_sha: Option<String>,
    pub hypothesis: String,
    #[serde(default)]
    pub diff_summary: String,
    pub eval_passed: bool,
    /// Normalized objective benchmark score (higher is better; default 1.0 on exit 0, 0.0 on fail).
    pub score: f64,
    pub duration_ms: u64,
    pub pareto_frontier: bool,
    /// Huxley-Gödel Machine Clade Metaproductivity estimate (score + descendant improvement rate).
    pub cmp_score: f64,
    pub status: EvolutionVariantStatus,
    #[serde(default)]
    pub eval_output: String,
    pub created_at: DateTime<Utc>,
}

/// Compact summary of both Layer-A and Layer-B evolution state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EvolutionSummary {
    pub open_episodes: u32,
    pub pending_candidates: u32,
    pub active_skills: u32,
    pub retired_skills: u32,
    pub campaigns_count: u32,
    pub passed_variants: u32,
    pub frontier_variants: u32,
}

pub const fn default_evolution_max_generations() -> u32 {
    DEFAULT_EVOLUTION_MAX_GENERATIONS
}
