use super::*;

// ============================================================================
// Shared User Core (`shared/USER.md`) & Shared Knowledge (`shared/KNOWLEDGE/`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    Approved,
    Rejected,
}

impl ProposalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct UserCoreProposal {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub session_id: Option<Uuid>,
    pub proposed_text: String,
    pub reason: String,
    pub status: ProposalStatus,
    pub created_at: DateTime<Utc>,
}

/// Where a knowledge document lives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeSource {
    /// Curated, editable `shared/KNOWLEDGE/<name>.md`.
    #[default]
    Shared,
    /// Read-only note in the external `[knowledge] vault_path` (name `vault:<relative path>`).
    Vault,
}

impl KnowledgeSource {
    pub const fn is_shared(&self) -> bool {
        matches!(self, Self::Shared)
    }
}

/// Name prefix of documents in the external vault (`vault:Projects/Plan.md`).
pub const KNOWLEDGE_VAULT_PREFIX: &str = "vault:";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KnowledgeDoc {
    pub name: String,
    pub content: String,
    pub updated_at: DateTime<Utc>,
    /// Omitted for shared documents.
    #[serde(default, skip_serializing_if = "KnowledgeSource::is_shared")]
    #[cfg_attr(feature = "ts", ts(as = "Option<KnowledgeSource>", optional))]
    pub source: KnowledgeSource,
    /// `content` is empty or shortened: request the full text with `ReadKnowledge`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct KnowledgeHit {
    pub name: String,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "KnowledgeSource::is_shared")]
    #[cfg_attr(feature = "ts", ts(as = "Option<KnowledgeSource>", optional))]
    pub source: KnowledgeSource,
}

// ============================================================================
// Central Skill & MCP Library
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum LibraryItemKind {
    Skill,
    Mcp,
}

impl LibraryItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Mcp => "mcp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct LibraryItem {
    pub id: Uuid,
    pub kind: LibraryItemKind,
    pub name: String,
    pub description: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct CreateLibraryItemSpec {
    pub kind: LibraryItemKind,
    pub name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
    pub description: String,
    pub content: String,
}

// ============================================================================
// Multi-Host Tailscale Mesh & Quota Analytics
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct HostNode {
    pub id: Uuid,
    pub name: String,
    pub ws_url: String,
    pub tailscale_name: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RemoteHostState {
    pub host: HostNode,
    pub connected: bool,
    pub bots: Vec<Bot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct BotCostSummary {
    pub bot_id: Uuid,
    pub bot_name: String,
    pub turns: u64,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct QuotaStats {
    pub utilization_pct: Option<f64>,
    pub throttle_pct: f64,
    pub total_cost_usd: f64,
    pub cache_hit_ratio: f64,
    pub bot_costs: Vec<BotCostSummary>,
}

/// Model descriptor discovered natively from an installed CLI engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EngineModelInfo {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EngineAvailability {
    pub engine: EngineKind,
    pub available: bool,
    pub version: Option<String>,
    pub logged_in: bool,
    #[serde(default)]
    pub models: Vec<EngineModelInfo>,
    /// Built-in ACP agent presets (only on the `EngineKind::Acp` entry).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acp_presets: Vec<AcpPresetInfo>,
}
