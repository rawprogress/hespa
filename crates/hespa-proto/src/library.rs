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

/// Validates and sanitizes a knowledge document name into a safe single-component slug.
/// Rejects path traversal attempts (`/`, `\`, `..`, null bytes) and empty names.
pub fn knowledge_doc_slug(raw_name: &str) -> Result<String, String> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return Err("knowledge document name cannot be empty".to_owned());
    }
    if trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(format!(
            "invalid knowledge document name `{trimmed}`: path separators and `..` are forbidden"
        ));
    }

    // `get` instead of slicing: the last three bytes may split a multi-byte character.
    let without_ext = match trimmed.len().checked_sub(3).and_then(|cut| {
        trimmed
            .get(cut..)
            .filter(|ext| ext.eq_ignore_ascii_case(".md"))
            .map(|_| &trimmed[..cut])
    }) {
        Some(stem) => stem,
        None => trimmed,
    };

    let mut slug = String::with_capacity(without_ext.len());
    let mut prev_dash = false;
    for ch in without_ext.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch.is_whitespace() || ch == '.') && !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        } else if !ch.is_ascii_alphanumeric()
            && ch != '-'
            && ch != '_'
            && !ch.is_whitespace()
            && ch != '.'
        {
            return Err(format!(
                "invalid character `{ch}` in knowledge document name `{trimmed}`"
            ));
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }

    if slug.is_empty() || slug == "." || slug == ".." {
        return Err(format!("invalid knowledge document name `{trimmed}`"));
    }

    // Verify filename is a single normal path component.
    let candidate = std::path::PathBuf::from(format!("{slug}.md"));
    let mut comps = candidate.components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(slug),
        _ => Err(format!("invalid knowledge document name `{trimmed}`")),
    }
}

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
    /// Name of the environment variable (or `secret:` ref) holding the peer token
    /// (`hespa host auth`); never the token itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub auth_token_env: Option<String>,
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
    /// Why the host is not connected (unreachable, authentication failed, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub error: Option<String>,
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
    /// Legacy: the last utilization any engine reported during a turn (percent). New
    /// clients read the per-engine windows in `engines`.
    pub utilization_pct: Option<f64>,
    /// Legacy: the near-limit threshold (percent) of `QuotaStatus::Near`. It no longer
    /// throttles anything; kept for older clients.
    pub throttle_pct: f64,
    pub total_cost_usd: f64,
    pub cache_hit_ratio: f64,
    pub bot_costs: Vec<BotCostSummary>,
    /// Usage limits per engine, in a fixed engine order. Engines without an official way
    /// to report limits are listed with `reported = false`.
    #[serde(default)]
    pub engines: Vec<EngineQuota>,
}

/// Share of a window (percent) from which an engine's status is `near`. Display only:
/// Hespa never holds back work because of engine usage.
pub const QUOTA_NEAR_LIMIT_PCT: f64 = 80.0;

/// How full an engine's usage limits are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum QuotaStatus {
    /// Every current window is below the near-limit threshold.
    Ok,
    /// A current window is at or above [`QUOTA_NEAR_LIMIT_PCT`].
    Near,
    /// The engine rejected requests or a window is used up.
    Limited,
    /// Nothing observed (yet), or every observed window has reset since.
    #[default]
    Unknown,
}

impl QuotaStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Near => "near",
            Self::Limited => "limited",
            Self::Unknown => "unknown",
        }
    }
}

/// Where a quota window value came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSource {
    /// Reported by the engine during a turn (Claude `rate_limit_event`, Codex
    /// `account/rateLimits/updated`).
    #[default]
    Stream,
    /// Fetched on demand through the engine CLI (`codex app-server`
    /// `account/rateLimits/read`, `agy usage --json`).
    Read,
}

/// One usage-limit window of an engine account (e.g. "5-hour", "weekly", "Opus weekly").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct QuotaWindow {
    /// Stable engine-specific id (`five_hour`, `seven_day_opus`, `codex:primary`,
    /// `gemini-weekly`); updates replace the window with the same key.
    pub key: String,
    /// Human label shown in the clients.
    pub label: String,
    /// Share of the window used, `0..=100`, when the engine reports it.
    #[serde(default)]
    pub used_pct: Option<f64>,
    /// Unix seconds when the window resets, when reported.
    #[serde(default)]
    pub resets_at: Option<i64>,
    /// The engine reported this window as exhausted (requests rejected).
    #[serde(default)]
    pub limited: bool,
    #[serde(default)]
    pub source: QuotaSource,
    /// Unix seconds when this value was observed (set by the daemon).
    #[serde(default)]
    pub observed_at: i64,
    /// `resets_at` has passed since the value was observed: the window has reset and its
    /// current use is unknown (set by the daemon when serving).
    #[serde(default)]
    pub stale: bool,
}

/// The latest observed usage limits of one engine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct EngineQuota {
    pub engine: EngineKind,
    /// Plan or account label when the engine reports one (e.g. Codex `plus`).
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub windows: Vec<QuotaWindow>,
    #[serde(default)]
    pub status: QuotaStatus,
    /// The engine has an official surface reporting its limits. `false`: "not reported
    /// by this engine".
    #[serde(default)]
    pub reported: bool,
    /// The daemon can fetch fresh values on demand (`refresh_engine_quotas`).
    #[serde(default)]
    pub can_refresh: bool,
    /// Unix seconds of the newest observed value.
    #[serde(default)]
    pub observed_at: Option<i64>,
    /// The newest value is older than an hour.
    #[serde(default)]
    pub stale: bool,
    /// Why the last on-demand refresh failed, if it did.
    #[serde(default)]
    pub error: Option<String>,
}

impl EngineQuota {
    /// Highest use among the windows that have not reset since they were observed.
    pub fn max_used_pct(&self) -> Option<f64> {
        self.windows
            .iter()
            .filter(|w| !w.stale)
            .filter_map(|w| w.used_pct.or(w.limited.then_some(100.0)))
            .reduce(f64::max)
    }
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
