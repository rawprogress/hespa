//! Cognitive memory maintenance: export, review digests, access-log compaction and the
//! optional embeddings configuration (`[memory]` in `config.toml`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{EpistemicState, MemoryFact};

/// File format of `hespa memory export`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum MemoryExportFormat {
    #[default]
    Json,
    Markdown,
}

impl MemoryExportFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Markdown => "markdown",
        }
    }

    /// File extension without the dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Markdown => "md",
        }
    }

    /// Parses `json`, `markdown` or `md` (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => Some(Self::Json),
            "markdown" | "md" => Some(Self::Markdown),
            _ => None,
        }
    }
}

/// A rendered memory export (reply to `ExportMemory`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryExport {
    pub format: MemoryExportFormat,
    /// Suggested file name, e.g. `hespa-memory-2026-12-10.md`.
    pub filename: String,
    pub content: String,
    pub fact_count: u32,
}

/// Why a fact was flagged by the memory review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum MemoryReviewReason {
    /// Two current facts disagree (same subject and predicate with different objects
    /// across scopes, or opposite predicates such as `likes`/`dislikes`).
    Contradiction,
    /// An inferred fact that was never confirmed or reinforced.
    LowConfidence,
    /// A current fact nobody recalled for a long time.
    Stale,
}

impl MemoryReviewReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Contradiction => "contradiction",
            Self::LowConfidence => "low_confidence",
            Self::Stale => "stale",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Contradiction => "Contradicting",
            Self::LowConfidence => "Low confidence",
            Self::Stale => "Stale",
        }
    }
}

/// One fact flagged by the memory review.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct MemoryReviewItem {
    pub reason: MemoryReviewReason,
    pub fact: MemoryFact,
    /// Plain-language explanation, e.g. `not recalled for 93 days`.
    pub detail: String,
    /// The other side of a contradiction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related: Option<MemoryFact>,
    /// Most recent recall or reinforcement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_access_at: Option<DateTime<Utc>>,
}

/// Result of a memory review: current facts that deserve a human look.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryReviewReport {
    pub generated_at: DateTime<Utc>,
    /// Current facts inspected.
    pub scanned_facts: u64,
    /// Threshold used for `stale` items.
    pub stale_after_days: u32,
    pub items: Vec<MemoryReviewItem>,
}

impl MemoryReviewReport {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Number of items flagged for `reason`.
    pub fn count(&self, reason: MemoryReviewReason) -> usize {
        self.items.iter().filter(|i| i.reason == reason).count()
    }

    /// One-line summary, e.g. `2 contradicting, 5 low-confidence, 3 stale facts`.
    pub fn summary_line(&self) -> String {
        if self.items.is_empty() {
            return format!(
                "Memory review: all {} current facts look fine",
                self.scanned_facts
            );
        }
        format!(
            "Memory review: {} contradicting, {} low-confidence, {} stale of {} current facts",
            self.count(MemoryReviewReason::Contradiction),
            self.count(MemoryReviewReason::LowConfidence),
            self.count(MemoryReviewReason::Stale),
            self.scanned_facts
        )
    }

    /// Markdown digest for the Inbox, channels and `hespa memory review`.
    pub fn to_markdown(&self) -> String {
        let mut out = format!("**{}**\n", self.summary_line());
        for reason in [
            MemoryReviewReason::Contradiction,
            MemoryReviewReason::LowConfidence,
            MemoryReviewReason::Stale,
        ] {
            let items: Vec<&MemoryReviewItem> =
                self.items.iter().filter(|i| i.reason == reason).collect();
            if items.is_empty() {
                continue;
            }
            out.push_str(&format!("\n{} ({})\n", reason.label(), items.len()));
            for item in items {
                out.push_str(&format!(
                    "- {} · {} — {} (`{}`)\n",
                    triple(&item.fact),
                    epistemic_label(item.fact.epistemic),
                    item.detail,
                    short_id(&item.fact.id.to_string())
                ));
            }
        }
        out.push_str(
            "\nConfirm what is still true, invalidate what is outdated: Memory view in the \
             Web/TUI, or `hespa memory confirm|forget <id>`.",
        );
        out
    }
}

fn triple(fact: &MemoryFact) -> String {
    format!("{} {} {}", fact.subject, fact.predicate, fact.object)
}

fn epistemic_label(state: EpistemicState) -> &'static str {
    match state {
        EpistemicState::Confirmed => "confirmed",
        EpistemicState::Inferred => "inferred",
    }
}

fn short_id(id: &str) -> &str {
    &id[..id.len().min(8)]
}

/// Outcome of an access-log compaction run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryCompaction {
    /// Facts whose older accesses were folded into their compacted summary.
    pub facts_compacted: u64,
    /// `memory_access_log` rows removed.
    pub rows_removed: u64,
}

/// Embedding index state reported with the memory stats.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct MemoryEmbeddingStatus {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Current facts with a vector for the configured model.
    pub embedded_facts: u64,
    /// Current facts still waiting for a vector.
    pub pending_facts: u64,
    /// Last endpoint error (cleared by the next successful request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// `[memory]` section of `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryConfig {
    /// Current facts not recalled for this many days are flagged as stale by the memory
    /// review (`memory_review` routine, `hespa memory review`).
    #[serde(default = "default_stale_after_days")]
    pub stale_after_days: u32,
    /// Optional semantic recall through an OpenAI-compatible `/v1/embeddings` endpoint.
    #[serde(default, skip_serializing_if = "MemoryEmbeddingsConfig::is_default")]
    pub embeddings: MemoryEmbeddingsConfig,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            stale_after_days: default_stale_after_days(),
            embeddings: MemoryEmbeddingsConfig::default(),
        }
    }
}

impl MemoryConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

const fn default_stale_after_days() -> u32 {
    60
}

/// `[memory.embeddings]`: off by default. When enabled, Hespa sends fact texts and recall
/// queries to `base_url` (Ollama, LM Studio, vLLM, llama.cpp, oMLX or a cloud API) and
/// blends cosine similarity into recall ranking. Lexical recall keeps working whenever
/// the endpoint is unreachable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts", optional_fields = nullable)
)]
pub struct MemoryEmbeddingsConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Base URL of the OpenAI-compatible API, e.g. `http://127.0.0.1:11434/v1`.
    /// `/embeddings` is appended unless the URL already ends with it.
    #[serde(default)]
    pub base_url: String,
    /// Embedding model name, e.g. `nomic-embed-text`.
    #[serde(default)]
    pub model: String,
    /// Environment variable holding the API key (`secret:` references are resolved via
    /// `secret_cmd`). Local endpoints usually need none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// Request timeout in seconds.
    #[serde(default = "default_embeddings_timeout_secs")]
    pub timeout_secs: u64,
    /// Facts embedded per request while backfilling.
    #[serde(default = "default_embeddings_batch_size")]
    pub batch_size: u32,
}

impl Default for MemoryEmbeddingsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            model: String::new(),
            api_key_env: None,
            timeout_secs: default_embeddings_timeout_secs(),
            batch_size: default_embeddings_batch_size(),
        }
    }
}

impl MemoryEmbeddingsConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Enabled with a base URL and a model.
    pub fn is_active(&self) -> bool {
        self.enabled && !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }
}

const fn default_embeddings_timeout_secs() -> u64 {
    10
}

const fn default_embeddings_batch_size() -> u32 {
    32
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn fact(subject: &str, predicate: &str, object: &str) -> MemoryFact {
        let now = Utc::now();
        MemoryFact {
            id: Uuid::nil(),
            bot_id: None,
            subject: subject.to_owned(),
            predicate: predicate.to_owned(),
            object: object.to_owned(),
            valid_from: now,
            valid_until: None,
            observed_at: now,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Inferred,
            base_salience: 0.0,
            access_count: 1,
            superseded_by: None,
            invalidation_reason: None,
        }
    }

    #[test]
    fn export_format_parses_aliases() {
        assert_eq!(
            MemoryExportFormat::parse("MD"),
            Some(MemoryExportFormat::Markdown)
        );
        assert_eq!(
            MemoryExportFormat::parse("json"),
            Some(MemoryExportFormat::Json)
        );
        assert_eq!(MemoryExportFormat::parse("csv"), None);
        assert_eq!(MemoryExportFormat::Markdown.extension(), "md");
    }

    #[test]
    fn review_markdown_groups_items_by_reason() {
        let report = MemoryReviewReport {
            generated_at: Utc::now(),
            scanned_facts: 12,
            stale_after_days: 60,
            items: vec![
                MemoryReviewItem {
                    reason: MemoryReviewReason::Stale,
                    fact: fact("api", "port", "8080"),
                    detail: "not recalled for 90 days".to_owned(),
                    related: None,
                    last_access_at: None,
                },
                MemoryReviewItem {
                    reason: MemoryReviewReason::Contradiction,
                    fact: fact("user", "likes", "tea"),
                    detail: "contradicts `user dislikes tea`".to_owned(),
                    related: Some(fact("user", "dislikes", "tea")),
                    last_access_at: None,
                },
            ],
        };
        let md = report.to_markdown();
        assert!(md.starts_with(
            "**Memory review: 1 contradicting, 0 low-confidence, 1 stale of 12 current facts**"
        ));
        let contradiction = md.find("Contradicting (1)").unwrap_or(usize::MAX);
        let stale = md.find("Stale (1)").unwrap_or(0);
        assert!(contradiction < stale, "{md}");
        assert!(md.contains("- api port 8080 · inferred — not recalled for 90 days (`00000000`)"));
        assert!(
            MemoryReviewReport::default()
                .summary_line()
                .contains("look fine")
        );
    }

    #[test]
    fn memory_config_defaults_are_off_and_roundtrip() {
        let cfg = MemoryConfig::default();
        assert!(cfg.is_default());
        assert!(!cfg.embeddings.is_active());
        let parsed: MemoryConfig =
            serde_json::from_str(r#"{"embeddings":{"enabled":true,"base_url":"http://127.0.0.1:11434/v1","model":"nomic-embed-text"}}"#)
                .unwrap_or_default();
        assert!(parsed.embeddings.is_active());
        assert_eq!(parsed.stale_after_days, 60);
        assert_eq!(parsed.embeddings.batch_size, 32);
    }
}
