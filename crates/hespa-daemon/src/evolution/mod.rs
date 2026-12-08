//! Hespa Scientific Recursive Self-Improvement (RSI) Engine.
//!
//! Strictly separated into two verify-first layers:
//! - **Layer A (`miner`, `pareto`, `agent_evo`)**: ACE + GEPA + Memento-Skills
//!   deterministic trace friction mining, atomic reflective candidate generation,
//!   lossless promote/rollback, and Pareto + regression auto-rollback gating.
//! - **Layer B (`archive`)**: DGM + HGM + SICA archive-based code evolution in
//!   isolated Git worktrees evaluated by an immutable external `eval_cmd` with
//!   anti-reward-hacking `protected_paths` and Huxley-Gödel Clade Metaproductivity
//!   (`cmp_score`) parent selection.

pub mod agent_evo;
pub mod archive;
pub mod miner;
pub mod pareto;
#[cfg(test)]
mod tests;

use hespa_proto::{
    EvolutionCampaign, EvolutionCandidate, EvolutionSummary, EvolutionVariant, FrictionEpisode,
};
use uuid::Uuid;

use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

/// Complete Layer-A + Layer-B snapshot returned for `ClientFrame::ListEvolution`.
#[derive(Debug, Clone)]
pub struct EvolutionSnapshotData {
    pub episodes: Vec<FrictionEpisode>,
    pub candidates: Vec<EvolutionCandidate>,
    pub campaigns: Vec<EvolutionCampaign>,
    pub variants: Vec<EvolutionVariant>,
    pub summary: EvolutionSummary,
}

impl SessionManager {
    /// Returns the complete Layer-A + Layer-B evolution snapshot from SQLite.
    pub fn evolution_snapshot(&self) -> Result<EvolutionSnapshotData, ManagerError> {
        let episodes = self.store.list_evolution_episodes(None, false, 200)?;
        let candidates = self.store.list_evolution_candidates(None)?;
        let campaigns = self.store.list_evolution_campaigns(None)?;
        let variants = self.store.list_evolution_variants(None)?;
        let summary = self.store.evolution_summary()?;
        Ok(EvolutionSnapshotData {
            episodes,
            candidates,
            campaigns,
            variants,
            summary,
        })
    }

    pub(crate) fn broadcast_evolution_summary(&self) {
        if let Ok(summary) = self.store.evolution_summary() {
            self.broadcast(DaemonBroadcast::EvolutionSummaryUpdated(summary));
        }
    }
}

/// Deterministic 64-bit FNV-1a hash formatted as 16 lowercase hex chars (zero external crates).
pub(crate) fn stable_hash_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Short 8-char hex prefix of a UUID (UTF-8 safe).
pub(crate) fn short_id(id: Uuid) -> String {
    let simple = id.simple().to_string();
    simple.get(..8).unwrap_or(&simple).to_owned()
}

/// UTF-8 safe char truncation with ellipsis when truncated.
pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

/// Collapses internal whitespace runs to single spaces and trims.
pub(crate) fn compact_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
