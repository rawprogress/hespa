//! Persistence for Scientific Recursive Self-Improvement (schema v10):
//! - Layer A: `evolution_episodes` (mined execution friction) & `evolution_candidates`
//! - Layer B: `evolution_campaigns` & `evolution_variants` (DGM/HGM/SICA archive)

use chrono::Utc;
use hespa_proto::{
    CreateEvolutionCampaignSpec, EvolutionArtifactKind, EvolutionCampaign, EvolutionCampaignStatus,
    EvolutionCandidate, EvolutionCandidateStatus, EvolutionSummary, EvolutionVariant,
    EvolutionVariantStatus, FrictionEpisode, FrictionKind, ParetoStatus,
};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store, parse_rfc3339_or_now};

impl Store {
    // =========================================================================
    // Layer A — Friction Episodes (`evolution_episodes`)
    // =========================================================================

    /// Inserts a mined friction episode or increments `occurrences` on `(session_id, fingerprint)`
    /// conflict, returning the persisted canonical row.
    pub fn upsert_evolution_episode(
        &self,
        ep: &FrictionEpisode,
    ) -> Result<FrictionEpisode, DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO evolution_episodes (
                id, bot_id, session_id, kind, fingerprint, tool_name,
                error_summary, recovery_summary, occurrences, mined_at, consumed
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(session_id, fingerprint) DO UPDATE SET
                kind = excluded.kind,
                occurrences = evolution_episodes.occurrences + 1,
                error_summary = excluded.error_summary,
                recovery_summary = CASE
                    WHEN TRIM(excluded.recovery_summary) != '' THEN excluded.recovery_summary
                    ELSE evolution_episodes.recovery_summary
                END,
                mined_at = excluded.mined_at",
            params![
                ep.id.to_string(),
                ep.bot_id.to_string(),
                ep.session_id.to_string(),
                ep.kind.as_str(),
                ep.fingerprint,
                ep.tool_name,
                ep.error_summary,
                ep.recovery_summary,
                i64::from(ep.occurrences.max(1)),
                ep.mined_at.to_rfc3339(),
                i64::from(ep.consumed),
            ],
        )?;

        conn.query_row(
            "SELECT id, bot_id, session_id, kind, fingerprint, tool_name,
                    error_summary, recovery_summary, occurrences, mined_at, consumed
             FROM evolution_episodes
             WHERE session_id = ?1 AND fingerprint = ?2",
            params![ep.session_id.to_string(), ep.fingerprint],
            row_to_episode,
        )
        .map_err(DbError::from)
    }

    pub fn list_evolution_episodes(
        &self,
        bot_id: Option<Uuid>,
        unconsumed_only: bool,
        limit: u32,
    ) -> Result<Vec<FrictionEpisode>, DbError> {
        let conn = self.lock_conn();
        let cap = i64::from(limit.clamp(1, 500));
        let mut out = Vec::new();
        match (bot_id, unconsumed_only) {
            (Some(bid), true) => {
                let mut stmt = conn.prepare(
                    "SELECT id, bot_id, session_id, kind, fingerprint, tool_name,
                            error_summary, recovery_summary, occurrences, mined_at, consumed
                     FROM evolution_episodes
                     WHERE bot_id = ?1 AND consumed = 0
                     ORDER BY mined_at DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![bid.to_string(), cap], row_to_episode)?;
                for row in rows {
                    out.push(row?);
                }
            }
            (Some(bid), false) => {
                let mut stmt = conn.prepare(
                    "SELECT id, bot_id, session_id, kind, fingerprint, tool_name,
                            error_summary, recovery_summary, occurrences, mined_at, consumed
                     FROM evolution_episodes
                     WHERE bot_id = ?1
                     ORDER BY consumed ASC, mined_at DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![bid.to_string(), cap], row_to_episode)?;
                for row in rows {
                    out.push(row?);
                }
            }
            (None, true) => {
                let mut stmt = conn.prepare(
                    "SELECT id, bot_id, session_id, kind, fingerprint, tool_name,
                            error_summary, recovery_summary, occurrences, mined_at, consumed
                     FROM evolution_episodes
                     WHERE consumed = 0
                     ORDER BY mined_at DESC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![cap], row_to_episode)?;
                for row in rows {
                    out.push(row?);
                }
            }
            (None, false) => {
                let mut stmt = conn.prepare(
                    "SELECT id, bot_id, session_id, kind, fingerprint, tool_name,
                            error_summary, recovery_summary, occurrences, mined_at, consumed
                     FROM evolution_episodes
                     ORDER BY consumed ASC, mined_at DESC
                     LIMIT ?1",
                )?;
                let rows = stmt.query_map(params![cap], row_to_episode)?;
                for row in rows {
                    out.push(row?);
                }
            }
        }
        Ok(out)
    }

    pub fn mark_episodes_consumed(&self, ids: &[Uuid]) -> Result<(), DbError> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        for id in ids {
            tx.execute(
                "UPDATE evolution_episodes SET consumed = 1 WHERE id = ?1",
                params![id.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // =========================================================================
    // Layer A — Evolution Candidates (`evolution_candidates`)
    // =========================================================================

    pub fn insert_evolution_candidate(
        &self,
        candidate: &EvolutionCandidate,
    ) -> Result<EvolutionCandidate, DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO evolution_candidates (
                id, bot_id, parent_candidate_id, artifact_kind, title, content,
                hypothesis, evidence_summary, source_session_id, status, pareto_status,
                library_item_id, uses, clean_turns, error_turns, avg_retries,
                created_at, updated_at, promoted_fact_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                candidate.id.to_string(),
                candidate.bot_id.to_string(),
                candidate.parent_candidate_id.map(|u| u.to_string()),
                candidate.artifact_kind.as_str(),
                candidate.title,
                candidate.content,
                candidate.hypothesis,
                candidate.evidence_summary,
                candidate.source_session_id.map(|u| u.to_string()),
                candidate.status.as_str(),
                candidate.pareto_status.as_str(),
                candidate.library_item_id.map(|u| u.to_string()),
                i64::from(candidate.uses),
                i64::from(candidate.clean_turns),
                i64::from(candidate.error_turns),
                candidate.avg_retries,
                candidate.created_at.to_rfc3339(),
                candidate.updated_at.to_rfc3339(),
                candidate.promoted_fact_id.map(|u| u.to_string()),
            ],
        )?;
        Ok(candidate.clone())
    }

    pub fn get_evolution_candidate(&self, id: Uuid) -> Result<EvolutionCandidate, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, bot_id, parent_candidate_id, artifact_kind, title, content,
                    hypothesis, evidence_summary, source_session_id, status, pareto_status,
                    library_item_id, uses, clean_turns, error_turns, avg_retries,
                    created_at, updated_at, promoted_fact_id
             FROM evolution_candidates WHERE id = ?1",
            params![id.to_string()],
            row_to_candidate,
        )
        .optional()?
        .ok_or(DbError::EvolutionCandidateNotFound(id))
    }

    pub fn list_evolution_candidates(
        &self,
        bot_id: Option<Uuid>,
    ) -> Result<Vec<EvolutionCandidate>, DbError> {
        let conn = self.lock_conn();
        let mut out = Vec::new();
        if let Some(bid) = bot_id {
            let mut stmt = conn.prepare(
                "SELECT id, bot_id, parent_candidate_id, artifact_kind, title, content,
                        hypothesis, evidence_summary, source_session_id, status, pareto_status,
                        library_item_id, uses, clean_turns, error_turns, avg_retries,
                        created_at, updated_at, promoted_fact_id
                 FROM evolution_candidates
                 WHERE bot_id = ?1
                 ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map(params![bid.to_string()], row_to_candidate)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, bot_id, parent_candidate_id, artifact_kind, title, content,
                        hypothesis, evidence_summary, source_session_id, status, pareto_status,
                        library_item_id, uses, clean_turns, error_turns, avg_retries,
                        created_at, updated_at, promoted_fact_id
                 FROM evolution_candidates
                 ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map([], row_to_candidate)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn list_active_evolution_candidates(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<EvolutionCandidate>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, parent_candidate_id, artifact_kind, title, content,
                    hypothesis, evidence_summary, source_session_id, status, pareto_status,
                    library_item_id, uses, clean_turns, error_turns, avg_retries,
                    created_at, updated_at, promoted_fact_id
             FROM evolution_candidates
             WHERE bot_id = ?1 AND status = 'active'
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![bot_id.to_string()], row_to_candidate)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn update_evolution_candidate_state(
        &self,
        id: Uuid,
        status: EvolutionCandidateStatus,
        pareto_status: Option<ParetoStatus>,
        library_item_id: Option<Option<Uuid>>,
    ) -> Result<EvolutionCandidate, DbError> {
        let existing = self.get_evolution_candidate(id)?;
        let next_pareto = pareto_status.unwrap_or(existing.pareto_status);
        let next_lib = library_item_id.unwrap_or(existing.library_item_id);
        let now = Utc::now().to_rfc3339();
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE evolution_candidates
                 SET status = ?1, pareto_status = ?2, library_item_id = ?3, updated_at = ?4
                 WHERE id = ?5",
                params![
                    status.as_str(),
                    next_pareto.as_str(),
                    next_lib.map(|u| u.to_string()),
                    now,
                    id.to_string(),
                ],
            )?
        };
        if affected == 0 {
            return Err(DbError::EvolutionCandidateNotFound(id));
        }
        self.get_evolution_candidate(id)
    }

    /// Records the memory fact a `memory_fact` promotion created (`None` = none).
    pub fn set_evolution_candidate_promoted_fact(
        &self,
        id: Uuid,
        fact_id: Option<Uuid>,
    ) -> Result<EvolutionCandidate, DbError> {
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE evolution_candidates SET promoted_fact_id = ?1 WHERE id = ?2",
                params![fact_id.map(|u| u.to_string()), id.to_string()],
            )?
        };
        if affected == 0 {
            return Err(DbError::EvolutionCandidateNotFound(id));
        }
        self.get_evolution_candidate(id)
    }

    pub fn update_evolution_candidate_metrics(
        &self,
        id: Uuid,
        uses: u32,
        clean_turns: u32,
        error_turns: u32,
        avg_retries: f64,
    ) -> Result<EvolutionCandidate, DbError> {
        let now = Utc::now().to_rfc3339();
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE evolution_candidates
                 SET uses = ?1, clean_turns = ?2, error_turns = ?3, avg_retries = ?4, updated_at = ?5
                 WHERE id = ?6",
                params![
                    i64::from(uses),
                    i64::from(clean_turns),
                    i64::from(error_turns),
                    avg_retries,
                    now,
                    id.to_string(),
                ],
            )?
        };
        if affected == 0 {
            return Err(DbError::EvolutionCandidateNotFound(id));
        }
        self.get_evolution_candidate(id)
    }

    pub fn update_evolution_candidate_pareto(
        &self,
        id: Uuid,
        pareto_status: ParetoStatus,
    ) -> Result<EvolutionCandidate, DbError> {
        let now = Utc::now().to_rfc3339();
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE evolution_candidates
                 SET pareto_status = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![pareto_status.as_str(), now, id.to_string()],
            )?
        };
        if affected == 0 {
            return Err(DbError::EvolutionCandidateNotFound(id));
        }
        self.get_evolution_candidate(id)
    }

    // =========================================================================
    // Layer B — Campaigns (`evolution_campaigns`)
    // =========================================================================

    pub fn create_evolution_campaign(
        &self,
        spec: &CreateEvolutionCampaignSpec,
        resolved_repo_path: &str,
    ) -> Result<EvolutionCampaign, DbError> {
        let clean_name = spec.name.trim();
        if clean_name.is_empty() {
            return Err(DbError::InvalidInput(
                "campaign name cannot be empty".to_owned(),
            ));
        }
        let clean_objective = spec.objective.trim();
        if clean_objective.is_empty() {
            return Err(DbError::InvalidInput(
                "campaign objective cannot be empty".to_owned(),
            ));
        }
        let clean_eval_cmd = spec.eval_cmd.trim();
        if clean_eval_cmd.is_empty() {
            return Err(DbError::InvalidInput(
                "campaign eval_cmd cannot be empty".to_owned(),
            ));
        }
        let clean_repo = resolved_repo_path.trim();
        if clean_repo.is_empty() {
            return Err(DbError::InvalidInput(
                "campaign repo_path cannot be empty".to_owned(),
            ));
        }

        let _ = self.get_bot(spec.bot_id)?;
        let now = Utc::now();
        let protected_paths: Vec<String> = spec
            .protected_paths
            .iter()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        let protected_json = serde_json::to_string(&protected_paths)?;
        let max_generations = spec.max_generations.max(1);

        let campaign = EvolutionCampaign {
            id: Uuid::new_v4(),
            name: clean_name.to_owned(),
            bot_id: spec.bot_id,
            repo_path: clean_repo.to_owned(),
            objective: clean_objective.to_owned(),
            eval_cmd: clean_eval_cmd.to_owned(),
            protected_paths,
            max_generations,
            current_generation: 0,
            status: EvolutionCampaignStatus::Idle,
            created_at: now,
            updated_at: now,
        };

        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO evolution_campaigns (
                id, name, bot_id, repo_path, objective, eval_cmd,
                protected_paths_json, max_generations, current_generation,
                status, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 'idle', ?9, ?9)",
            params![
                campaign.id.to_string(),
                campaign.name,
                campaign.bot_id.to_string(),
                campaign.repo_path,
                campaign.objective,
                campaign.eval_cmd,
                protected_json,
                i64::from(campaign.max_generations),
                now.to_rfc3339(),
            ],
        )?;
        Ok(campaign)
    }

    pub fn get_evolution_campaign(&self, id: Uuid) -> Result<EvolutionCampaign, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, name, bot_id, repo_path, objective, eval_cmd,
                    protected_paths_json, max_generations, current_generation,
                    status, created_at, updated_at
             FROM evolution_campaigns WHERE id = ?1",
            params![id.to_string()],
            row_to_campaign,
        )
        .optional()?
        .ok_or(DbError::EvolutionCampaignNotFound(id))
    }

    pub fn list_evolution_campaigns(
        &self,
        bot_id: Option<Uuid>,
    ) -> Result<Vec<EvolutionCampaign>, DbError> {
        let conn = self.lock_conn();
        let mut out = Vec::new();
        if let Some(bid) = bot_id {
            let mut stmt = conn.prepare(
                "SELECT id, name, bot_id, repo_path, objective, eval_cmd,
                        protected_paths_json, max_generations, current_generation,
                        status, created_at, updated_at
                 FROM evolution_campaigns
                 WHERE bot_id = ?1
                 ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map(params![bid.to_string()], row_to_campaign)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, name, bot_id, repo_path, objective, eval_cmd,
                        protected_paths_json, max_generations, current_generation,
                        status, created_at, updated_at
                 FROM evolution_campaigns
                 ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map([], row_to_campaign)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn update_evolution_campaign_progress(
        &self,
        id: Uuid,
        current_generation: u32,
        status: EvolutionCampaignStatus,
    ) -> Result<EvolutionCampaign, DbError> {
        let now = Utc::now().to_rfc3339();
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE evolution_campaigns
                 SET current_generation = ?1, status = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![
                    i64::from(current_generation),
                    status.as_str(),
                    now,
                    id.to_string(),
                ],
            )?
        };
        if affected == 0 {
            return Err(DbError::EvolutionCampaignNotFound(id));
        }
        self.get_evolution_campaign(id)
    }

    pub fn delete_evolution_campaign(&self, id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM evolution_campaigns WHERE id = ?1",
            params![id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::EvolutionCampaignNotFound(id));
        }
        Ok(())
    }

    // =========================================================================
    // Layer B — Archived Code Variants (`evolution_variants`)
    // =========================================================================

    pub fn insert_evolution_variant(
        &self,
        v: &EvolutionVariant,
    ) -> Result<EvolutionVariant, DbError> {
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO evolution_variants (
                id, campaign_id, parent_variant_id, generation, branch_name, worktree_path,
                commit_sha, hypothesis, diff_summary, eval_passed, score, duration_ms,
                pareto_frontier, cmp_score, status, eval_output, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                v.id.to_string(),
                v.campaign_id.to_string(),
                v.parent_variant_id.map(|u| u.to_string()),
                i64::from(v.generation),
                v.branch_name,
                v.worktree_path,
                v.commit_sha,
                v.hypothesis,
                v.diff_summary,
                i64::from(v.eval_passed),
                v.score,
                i64::try_from(v.duration_ms).unwrap_or(i64::MAX),
                i64::from(v.pareto_frontier),
                v.cmp_score,
                v.status.as_str(),
                v.eval_output,
                v.created_at.to_rfc3339(),
            ],
        )?;
        Ok(v.clone())
    }

    pub fn get_evolution_variant(&self, id: Uuid) -> Result<EvolutionVariant, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, campaign_id, parent_variant_id, generation, branch_name, worktree_path,
                    commit_sha, hypothesis, diff_summary, eval_passed, score, duration_ms,
                    pareto_frontier, cmp_score, status, eval_output, created_at
             FROM evolution_variants WHERE id = ?1",
            params![id.to_string()],
            row_to_variant,
        )
        .optional()?
        .ok_or(DbError::EvolutionVariantNotFound(id))
    }

    pub fn list_evolution_variants(
        &self,
        campaign_id: Option<Uuid>,
    ) -> Result<Vec<EvolutionVariant>, DbError> {
        let conn = self.lock_conn();
        let mut out = Vec::new();
        if let Some(cid) = campaign_id {
            let mut stmt = conn.prepare(
                "SELECT id, campaign_id, parent_variant_id, generation, branch_name, worktree_path,
                        commit_sha, hypothesis, diff_summary, eval_passed, score, duration_ms,
                        pareto_frontier, cmp_score, status, eval_output, created_at
                 FROM evolution_variants
                 WHERE campaign_id = ?1
                 ORDER BY generation DESC, created_at DESC",
            )?;
            let rows = stmt.query_map(params![cid.to_string()], row_to_variant)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, campaign_id, parent_variant_id, generation, branch_name, worktree_path,
                        commit_sha, hypothesis, diff_summary, eval_passed, score, duration_ms,
                        pareto_frontier, cmp_score, status, eval_output, created_at
                 FROM evolution_variants
                 ORDER BY created_at DESC",
            )?;
            let rows = stmt.query_map([], row_to_variant)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn update_evolution_variant_pareto_cmp(
        &self,
        updates: &[(Uuid, bool, f64)],
    ) -> Result<(), DbError> {
        if updates.is_empty() {
            return Ok(());
        }
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        for &(id, pareto_frontier, cmp_score) in updates {
            tx.execute(
                "UPDATE evolution_variants
                 SET pareto_frontier = ?1, cmp_score = ?2
                 WHERE id = ?3",
                params![i64::from(pareto_frontier), cmp_score, id.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_evolution_variant_status(
        &self,
        id: Uuid,
        status: EvolutionVariantStatus,
    ) -> Result<EvolutionVariant, DbError> {
        let affected = {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE evolution_variants SET status = ?1 WHERE id = ?2",
                params![status.as_str(), id.to_string()],
            )?
        };
        if affected == 0 {
            return Err(DbError::EvolutionVariantNotFound(id));
        }
        self.get_evolution_variant(id)
    }

    // =========================================================================
    // Compact Summary
    // =========================================================================

    pub fn evolution_summary(&self) -> Result<EvolutionSummary, DbError> {
        let conn = self.lock_conn();
        let open_episodes = count_query(
            &conn,
            "SELECT COUNT(*) FROM evolution_episodes WHERE consumed = 0",
        )?;
        let pending_candidates = count_query(
            &conn,
            "SELECT COUNT(*) FROM evolution_candidates WHERE status IN ('candidate', 'verified')",
        )?;
        let active_skills = count_query(
            &conn,
            "SELECT COUNT(*) FROM evolution_candidates WHERE status = 'active'",
        )?;
        let retired_skills = count_query(
            &conn,
            "SELECT COUNT(*) FROM evolution_candidates WHERE status = 'retired'",
        )?;
        let campaigns_count = count_query(&conn, "SELECT COUNT(*) FROM evolution_campaigns")?;
        let passed_variants = count_query(
            &conn,
            "SELECT COUNT(*) FROM evolution_variants WHERE status IN ('passed', 'promoted')",
        )?;
        let frontier_variants = count_query(
            &conn,
            "SELECT COUNT(*) FROM evolution_variants WHERE pareto_frontier != 0 AND status IN ('passed', 'promoted')",
        )?;

        Ok(EvolutionSummary {
            open_episodes,
            pending_candidates,
            active_skills,
            retired_skills,
            campaigns_count,
            passed_variants,
            frontier_variants,
        })
    }
}

fn count_query(conn: &rusqlite::Connection, sql: &str) -> Result<u32, DbError> {
    let n: i64 = conn.query_row(sql, [], |r| r.get(0))?;
    Ok(u32::try_from(n.max(0)).unwrap_or(u32::MAX))
}

fn row_to_episode(row: &rusqlite::Row<'_>) -> rusqlite::Result<FrictionEpisode> {
    let id_str: String = row.get(0)?;
    let bot_id_str: String = row.get(1)?;
    let session_id_str: String = row.get(2)?;
    let kind_str: String = row.get(3)?;
    let fingerprint: String = row.get(4)?;
    let tool_name: Option<String> = row.get(5)?;
    let error_summary: String = row.get(6)?;
    let recovery_summary: String = row.get(7)?;
    let occurrences_i64: i64 = row.get(8)?;
    let mined_str: String = row.get(9)?;
    let consumed_i64: i64 = row.get(10)?;

    Ok(FrictionEpisode {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        session_id: Uuid::parse_str(&session_id_str).unwrap_or_else(|_| Uuid::nil()),
        kind: FrictionKind::parse_str(&kind_str),
        fingerprint,
        tool_name,
        error_summary,
        recovery_summary,
        occurrences: u32::try_from(occurrences_i64.max(1)).unwrap_or(1),
        mined_at: parse_rfc3339_or_now(&mined_str),
        consumed: consumed_i64 != 0,
    })
}

fn row_to_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvolutionCandidate> {
    let id_str: String = row.get(0)?;
    let bot_id_str: String = row.get(1)?;
    let parent_str: Option<String> = row.get(2)?;
    let kind_str: String = row.get(3)?;
    let title: String = row.get(4)?;
    let content: String = row.get(5)?;
    let hypothesis: String = row.get(6)?;
    let evidence_summary: String = row.get(7)?;
    let source_sid_str: Option<String> = row.get(8)?;
    let status_str: String = row.get(9)?;
    let pareto_str: String = row.get(10)?;
    let lib_str: Option<String> = row.get(11)?;
    let uses_i64: i64 = row.get(12)?;
    let clean_i64: i64 = row.get(13)?;
    let err_i64: i64 = row.get(14)?;
    let avg_retries: f64 = row.get(15)?;
    let created_str: String = row.get(16)?;
    let updated_str: String = row.get(17)?;
    let fact_str: Option<String> = row.get(18)?;

    Ok(EvolutionCandidate {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        parent_candidate_id: parent_str.and_then(|s| Uuid::parse_str(&s).ok()),
        artifact_kind: EvolutionArtifactKind::parse_str(&kind_str),
        title,
        content,
        hypothesis,
        evidence_summary,
        source_session_id: source_sid_str.and_then(|s| Uuid::parse_str(&s).ok()),
        status: EvolutionCandidateStatus::parse_str(&status_str),
        pareto_status: ParetoStatus::parse_str(&pareto_str),
        library_item_id: lib_str.and_then(|s| Uuid::parse_str(&s).ok()),
        promoted_fact_id: fact_str.and_then(|s| Uuid::parse_str(&s).ok()),
        uses: u32::try_from(uses_i64.max(0)).unwrap_or(0),
        clean_turns: u32::try_from(clean_i64.max(0)).unwrap_or(0),
        error_turns: u32::try_from(err_i64.max(0)).unwrap_or(0),
        avg_retries,
        created_at: parse_rfc3339_or_now(&created_str),
        updated_at: parse_rfc3339_or_now(&updated_str),
    })
}

fn row_to_campaign(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvolutionCampaign> {
    let id_str: String = row.get(0)?;
    let name: String = row.get(1)?;
    let bot_id_str: String = row.get(2)?;
    let repo_path: String = row.get(3)?;
    let objective: String = row.get(4)?;
    let eval_cmd: String = row.get(5)?;
    let protected_json: String = row.get(6)?;
    let max_gen_i64: i64 = row.get(7)?;
    let cur_gen_i64: i64 = row.get(8)?;
    let status_str: String = row.get(9)?;
    let created_str: String = row.get(10)?;
    let updated_str: String = row.get(11)?;

    Ok(EvolutionCampaign {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        name,
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        repo_path,
        objective,
        eval_cmd,
        protected_paths: serde_json::from_str(&protected_json).unwrap_or_default(),
        max_generations: u32::try_from(max_gen_i64.max(1)).unwrap_or(1),
        current_generation: u32::try_from(cur_gen_i64.max(0)).unwrap_or(0),
        status: EvolutionCampaignStatus::parse_str(&status_str),
        created_at: parse_rfc3339_or_now(&created_str),
        updated_at: parse_rfc3339_or_now(&updated_str),
    })
}

fn row_to_variant(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvolutionVariant> {
    let id_str: String = row.get(0)?;
    let campaign_id_str: String = row.get(1)?;
    let parent_str: Option<String> = row.get(2)?;
    let gen_i64: i64 = row.get(3)?;
    let branch_name: String = row.get(4)?;
    let worktree_path: String = row.get(5)?;
    let commit_sha: Option<String> = row.get(6)?;
    let hypothesis: String = row.get(7)?;
    let diff_summary: String = row.get(8)?;
    let eval_passed_i64: i64 = row.get(9)?;
    let score: f64 = row.get(10)?;
    let duration_i64: i64 = row.get(11)?;
    let pareto_i64: i64 = row.get(12)?;
    let cmp_score: f64 = row.get(13)?;
    let status_str: String = row.get(14)?;
    let eval_output: String = row.get(15)?;
    let created_str: String = row.get(16)?;

    Ok(EvolutionVariant {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        campaign_id: Uuid::parse_str(&campaign_id_str).unwrap_or_else(|_| Uuid::nil()),
        parent_variant_id: parent_str.and_then(|s| Uuid::parse_str(&s).ok()),
        generation: u32::try_from(gen_i64.max(0)).unwrap_or(0),
        branch_name,
        worktree_path,
        commit_sha,
        hypothesis,
        diff_summary,
        eval_passed: eval_passed_i64 != 0,
        score,
        duration_ms: u64::try_from(duration_i64.max(0)).unwrap_or(0),
        pareto_frontier: pareto_i64 != 0,
        cmp_score,
        status: EvolutionVariantStatus::parse_str(&status_str),
        eval_output,
        created_at: parse_rfc3339_or_now(&created_str),
    })
}
