//! GEPA 2D Pareto Frontier & Post-Deployment Outcome Telemetry (Layer A — 0 LLM tokens).
//!
//! Tracks real post-deployment turn outcomes for every `Active` evolved candidate,
//! classifies measured candidates (`uses >= 2`) onto the 2D Pareto frontier
//! `(clean_rate DESC, avg_retries ASC)`, and automatically rolls back any active
//! candidate that regresses (`uses >= 4 && clean_rate < 0.50`).

use hespa_proto::{EvolutionCandidate, EvolutionCandidateStatus, ParetoStatus};
use uuid::Uuid;

use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

const MIN_PARETO_USES: u32 = 2;
const REGRESSION_MIN_USES: u32 = 4;
const REGRESSION_CLEAN_RATE_THRESHOLD: f64 = 0.50;
const EPS: f64 = 1e-9;

/// Returns `clean_turns / uses` (or `0.0` when `uses == 0`).
pub fn clean_rate(candidate: &EvolutionCandidate) -> f64 {
    if candidate.uses == 0 {
        0.0
    } else {
        f64::from(candidate.clean_turns) / f64::from(candidate.uses)
    }
}

/// Pure 2D Pareto classification over `(clean_rate DESC, avg_retries ASC)` + regression detection.
///
/// - `uses < 2` -> `Unmeasured`
/// - `status == Active && uses >= 4 && clean_rate < 0.50` -> `Regressed`
/// - Among measured non-regressed candidates (`uses >= 2`, excluding `Rejected` / `Retired`):
///   `Dominated` if another candidate has `>= clean_rate` AND `<= avg_retries` with at least
///   one strict improvement; otherwise `Frontier`.
pub fn classify_candidates_pareto(candidates: &[EvolutionCandidate]) -> Vec<(Uuid, ParetoStatus)> {
    let mut regressed_flags: Vec<bool> = Vec::with_capacity(candidates.len());
    let mut eligible_indices: Vec<usize> = Vec::new();

    for (idx, c) in candidates.iter().enumerate() {
        let is_regressed = c.status == EvolutionCandidateStatus::Active
            && c.uses >= REGRESSION_MIN_USES
            && clean_rate(c) + EPS < REGRESSION_CLEAN_RATE_THRESHOLD;
        regressed_flags.push(is_regressed);

        let is_eligible = !is_regressed
            && c.uses >= MIN_PARETO_USES
            && !matches!(
                c.status,
                EvolutionCandidateStatus::Rejected | EvolutionCandidateStatus::Retired
            );
        if is_eligible {
            eligible_indices.push(idx);
        }
    }

    let mut results = Vec::with_capacity(candidates.len());
    for (idx, c) in candidates.iter().enumerate() {
        if regressed_flags[idx] {
            results.push((c.id, ParetoStatus::Regressed));
            continue;
        }
        if matches!(
            c.status,
            EvolutionCandidateStatus::Rejected | EvolutionCandidateStatus::Retired
        ) {
            results.push((c.id, c.pareto_status));
            continue;
        }
        if c.uses < MIN_PARETO_USES {
            results.push((c.id, ParetoStatus::Unmeasured));
            continue;
        }

        let rate_a = clean_rate(c);
        let retries_a = c.avg_retries;
        let dominated = eligible_indices.iter().any(|&other_idx| {
            if other_idx == idx {
                return false;
            }
            let other = &candidates[other_idx];
            let rate_b = clean_rate(other);
            let retries_b = other.avg_retries;
            let at_least_as_good = rate_b + EPS >= rate_a && retries_b <= retries_a + EPS;
            let strictly_better = rate_b > rate_a + EPS || retries_b + EPS < retries_a;
            at_least_as_good && strictly_better
        });

        let status = if dominated {
            ParetoStatus::Dominated
        } else {
            ParetoStatus::Frontier
        };
        results.push((c.id, status));
    }

    results
}

impl SessionManager {
    /// Records deterministic post-deployment turn telemetry for every `Active` candidate
    /// belonging to `bot_id`, then recomputes 2D Pareto dominance and auto-rolls back
    /// any candidate that regresses below the clean-rate floor.
    pub fn record_turn_outcome(
        &self,
        bot_id: Uuid,
        had_error: bool,
        retries: u32,
    ) -> Result<Vec<EvolutionCandidate>, ManagerError> {
        let active = self.store.list_active_evolution_candidates(bot_id)?;
        if active.is_empty() {
            return Ok(Vec::new());
        }
        // A context delta only shaped this turn if the engine's persona file holds it
        // (an engine switch can leave it in another engine's file).
        let persona = self.store.get_bot(bot_id).ok().map(|bot| {
            std::fs::read_to_string(
                std::path::Path::new(&bot.workspace_path)
                    .join(crate::db::persona_filename(bot.engine)),
            )
            .unwrap_or_default()
        });

        for candidate in active {
            if candidate.artifact_kind == hespa_proto::EvolutionArtifactKind::ContextDelta
                && let Some(text) = &persona
                && !text.contains(&super::agent_evo::ace_delta_markers(candidate.id).0)
            {
                continue;
            }
            let new_uses = candidate.uses.saturating_add(1);
            let new_clean = if had_error {
                candidate.clean_turns
            } else {
                candidate.clean_turns.saturating_add(1)
            };
            let new_err = if had_error {
                candidate.error_turns.saturating_add(1)
            } else {
                candidate.error_turns
            };
            let new_avg_retries = ((candidate.avg_retries * f64::from(candidate.uses))
                + f64::from(retries))
                / f64::from(new_uses);

            let updated = self.store.update_evolution_candidate_metrics(
                candidate.id,
                new_uses,
                new_clean,
                new_err,
                new_avg_retries,
            )?;
            self.broadcast(DaemonBroadcast::EvolutionCandidateUpdated(updated));
        }

        self.recompute_pareto(bot_id)
    }

    /// Recomputes 2D GEPA Pareto dominance over `(clean_rate DESC, avg_retries ASC)`
    /// for all candidates of `bot_id`, automatically rolling back any `Active` candidate
    /// with `uses >= 4 && clean_rate < 0.50`.
    pub fn recompute_pareto(&self, bot_id: Uuid) -> Result<Vec<EvolutionCandidate>, ManagerError> {
        let candidates = self.store.list_evolution_candidates(Some(bot_id))?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let classifications = classify_candidates_pareto(&candidates);
        let mut regressed_ids = Vec::new();
        let mut any_changed = false;

        for (candidate, (_, new_pareto)) in candidates.iter().zip(classifications.iter()) {
            if *new_pareto == ParetoStatus::Regressed
                && candidate.status == EvolutionCandidateStatus::Active
            {
                regressed_ids.push(candidate.id);
                continue;
            }
            if candidate.pareto_status != *new_pareto {
                let updated = self
                    .store
                    .update_evolution_candidate_pareto(candidate.id, *new_pareto)?;
                self.broadcast(DaemonBroadcast::EvolutionCandidateUpdated(updated));
                any_changed = true;
            }
        }

        // Auto-rollback every regressed active candidate (detaches skill / removes ACE block
        // and posts a clear Inbox notice).
        for regressed_id in regressed_ids {
            let _ = self.auto_rollback_regressed_candidate(regressed_id)?;
            any_changed = true;
        }

        if any_changed {
            self.broadcast_evolution_summary();
        }

        Ok(self.store.list_evolution_candidates(Some(bot_id))?)
    }
}
