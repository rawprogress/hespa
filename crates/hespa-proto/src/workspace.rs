use super::*;

// ============================================================================
// Bi-Temporal ACT-R Cognitive Memory (Zep/Graphiti + Anderson ACT-R)
// ============================================================================

/// Epistemic governance state of a semantic memory fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicState {
    /// Explicitly verified by the user or direct authoritative observation.
    Confirmed,
    /// Extracted/inferred by a bot; lower retrieval weight until confirmed.
    #[default]
    Inferred,
}

impl EpistemicState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Inferred => "inferred",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("confirmed") {
            Self::Confirmed
        } else {
            Self::Inferred
        }
    }
}

/// A bi-temporal semantic memory triple `(subject, predicate, object)` with
/// full episodic provenance and non-destructive contradiction invalidation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryFact {
    pub id: Uuid,
    /// `None` = shared across all bots; `Some(id)` = scoped to a specific bot.
    pub bot_id: Option<Uuid>,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    /// Timeline 1 (world validity): when this fact became true.
    pub valid_from: DateTime<Utc>,
    /// Timeline 1 (world validity): `None` while currently valid; set when superseded/invalidated.
    pub valid_until: Option<DateTime<Utc>>,
    /// Timeline 2 (system observation): when Hespa learned this fact.
    pub observed_at: DateTime<Utc>,
    /// Exact episodic provenance back to the originating session & sequence number.
    pub source_session_id: Option<Uuid>,
    pub source_seq: Option<i64>,
    pub epistemic: EpistemicState,
    /// ACT-R base-level salience offset (`B_i`).
    pub base_salience: f64,
    pub access_count: u32,
    pub superseded_by: Option<Uuid>,
    pub invalidation_reason: Option<String>,
}

/// Input spec to record a new bi-temporal fact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct RememberFactSpec {
    pub bot_id: Option<Uuid>,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    #[serde(default)]
    pub valid_from: Option<DateTime<Utc>>,
    #[serde(default)]
    pub source_session_id: Option<Uuid>,
    #[serde(default)]
    pub source_seq: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<EpistemicState>", optional))]
    pub epistemic: EpistemicState,
    #[serde(default)]
    pub base_salience: Option<f64>,
}

/// A recalled fact with its combined BM25 + ACT-R + spreading activation score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RecalledFact {
    pub fact: MemoryFact,
    pub score: f64,
    pub activation: f64,
    /// `0` = direct lexical/entity match, `1` = 1-hop entity spreading activation.
    pub hop_distance: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct MemoryStats {
    pub active_facts: u64,
    pub invalidated_facts: u64,
    pub confirmed_facts: u64,
    pub inferred_facts: u64,
    /// Recalls and reinforcements, including those folded into compacted summaries.
    pub total_recalls: u64,
    /// Rows currently held in the access log (bounded by compaction).
    #[serde(default)]
    pub access_log_rows: u64,
    /// Embedding index state (`None` when the daemon did not report it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub embeddings: Option<MemoryEmbeddingStatus>,
}

// ============================================================================
// War-Rooms (Multi-Bot Shared Rooms)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Room {
    pub id: Uuid,
    pub name: String,
    pub bot_ids: Vec<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct RoomMessage {
    pub id: i64,
    pub room_id: Uuid,
    /// `"user"` or the bot's name.
    pub sender: String,
    pub sender_bot_id: Option<Uuid>,
    pub text: String,
    pub ts: DateTime<Utc>,
}

// ============================================================================
// Git Worktree Actions & Turn Checkpoints (`/rewind`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeActionKind {
    Diff,
    Merge,
    RebaseMerge,
    CreatePr,
    Discard,
}

/// Structured per-file diff entry for file-by-file worktree & Kanban code review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct WorktreeDiffFile {
    pub path: String,
    /// Git status indicator (`M`, `A`, `D`, `R`, `??`).
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub patch: String,
}

/// An inline review comment anchored to a file (and optional line number) in a worktree diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct DiffReviewComment {
    pub file: String,
    #[serde(default)]
    pub line: Option<u32>,
    pub body: String,
}

impl Checkpoint {
    /// The checkpoint "Rewind to here" restores for the message at event `seq`: the first
    /// one taken at or after it. Checkpoints are captured right before a turn starts, so
    /// for a user message this is the state before its turn ran, and for a reply the
    /// state right after it. `None` when no turn started since (nothing to rewind).
    pub fn for_message(checkpoints: &[Self], seq: i64) -> Option<&Self> {
        checkpoints
            .iter()
            .filter(|cp| cp.seq >= seq)
            .min_by_key(|cp| (cp.seq, cp.created_at))
    }
}

/// Side of a diff line a review comment is anchored to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSide {
    /// A deleted line (old line number).
    Old,
    /// An added or context line (new line number), or the whole file.
    #[default]
    New,
}

/// An inline comment of an unsent diff review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ReviewDraftComment {
    pub file: String,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub side: ReviewSide,
    pub body: String,
}

/// A file marked as reviewed ("seen"). `fingerprint` identifies the patch that was seen
/// (FNV-1a 64 of its UTF-8 bytes, hex); a changed patch counts as unseen again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ReviewSeenFile {
    pub path: String,
    #[serde(default)]
    pub fingerprint: String,
}

/// Unsent diff review of a session's worktree: inline comments, the summary and the
/// files marked as seen. Stored by the daemon per session, so it survives reloads and
/// is shared between the TUI and the Web PWA; cleared when the review is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ReviewDraft {
    #[serde(default)]
    pub comments: Vec<ReviewDraftComment>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub seen: Vec<ReviewSeenFile>,
    /// Set by the daemon when it stores the draft.
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
}

impl ReviewDraft {
    /// Whether there is nothing worth keeping.
    pub fn is_empty(&self) -> bool {
        self.comments.is_empty() && self.summary.trim().is_empty() && self.seen.is_empty()
    }

    /// Whether `path` is marked seen for exactly `fingerprint`.
    pub fn is_seen(&self, path: &str, fingerprint: &str) -> bool {
        self.seen
            .iter()
            .any(|s| s.path == path && s.fingerprint == fingerprint)
    }

    /// Marks `path` (at `fingerprint`) seen or unseen; returns the new state.
    pub fn toggle_seen(&mut self, path: &str, fingerprint: &str) -> bool {
        if self.is_seen(path, fingerprint) {
            self.seen.retain(|s| s.path != path);
            false
        } else {
            self.seen.retain(|s| s.path != path);
            self.seen.push(ReviewSeenFile {
                path: path.to_owned(),
                fingerprint: fingerprint.to_owned(),
            });
            true
        }
    }

    /// The comments as sent with `submit_review_comments` (comments on deleted lines
    /// say so in their body).
    pub fn wire_comments(&self) -> Vec<DiffReviewComment> {
        self.comments
            .iter()
            .map(|c| DiffReviewComment {
                file: c.file.clone(),
                line: c.line,
                body: match (c.side, c.line) {
                    (ReviewSide::Old, Some(line)) => format!("[deleted L{line}] {}", c.body),
                    _ => c.body.clone(),
                },
            })
            .collect()
    }
}

/// Fingerprint of a file patch for [`ReviewSeenFile`]: FNV-1a 64 over its UTF-8 bytes,
/// as 16 lowercase hex digits (the Web PWA computes the same value).
pub fn review_patch_fingerprint(patch: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in patch.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Checkpoint {
    pub id: Uuid,
    pub session_id: Uuid,
    pub seq: i64,
    pub git_head: String,
    /// Optional `git stash create` tree hash capturing dirty working tree state.
    pub stash_ref: Option<String>,
    pub label: String,
    pub created_at: DateTime<Utc>,
}

// ============================================================================
// Live Audit Trail (`/audit`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AuditEntry {
    pub id: i64,
    pub ts: DateTime<Utc>,
    pub bot_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
    /// e.g. `"tool_call"`, `"permission"`, `"webhook"`, `"pre_check_skip"`, `"job_fired"`, `"memory_write"`, `"memory_invalidate"`, `"worktree_merge"`, `"rewind"`.
    pub kind: String,
    pub summary: String,
}
