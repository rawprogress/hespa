//! Layer A — ACE Reflector & Curator (`evolve_bot`, promote, reject, lossless rollback).
//!
//! Grounded in ACE (Agentic Context Engineering), GEPA, and Memento-Skills:
//! - Verify-First: never spawns an LLM reflection turn when no unconsumed friction exists.
//! - Incremental ACE context deltas delimited by `<!-- hespa:evo:<short_id> -->` prevent
//!   Context Collapse and guarantee lossless surgical rollback.
//! - Skills materialize into native engine skill directories via `sync_bot_workspace_library`.
//! - Memory facts store as `EpistemicState::Confirmed` in `memory.db` upon human promotion.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use hespa_engine::LaunchConfig;
use hespa_proto::{
    BotSandboxConfig, CreateLibraryItemSpec, EpistemicState, EventPayload, EvolutionArtifactKind,
    EvolutionCandidate, EvolutionCandidateStatus, FrictionEpisode, LibraryItemKind, ParetoStatus,
    PermissionMode, RememberFactSpec, SandboxMode,
};
use serde::Deserialize;
use tokio::time::timeout;
use uuid::Uuid;

use super::pareto::clean_rate;
use super::{short_id, truncate_chars};
use crate::db::{DbError, all_persona_filenames, persona_filename};
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

const REFLECT_TURN_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_EPISODES_PER_REFLECT: u32 = 10;
const MAX_PROPOSALS_PER_REFLECT: usize = 3;

/// Parsed atomic proposal returned by the ACE reflection turn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProposedEvolution {
    #[serde(default = "default_artifact_kind_str")]
    pub artifact_kind: String,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub hypothesis: String,
}

fn default_artifact_kind_str() -> String {
    "skill".to_owned()
}

/// Defensively extracts up to 3 atomic `ProposedEvolution` entries from raw LLM output,
/// supporting raw JSON arrays, fenced ```json ... ``` code blocks, or JSON arrays
/// embedded within surrounding prose.
pub fn parse_reflection_proposals(raw: &str) -> Vec<ProposedEvolution> {
    let candidates = extract_json_array_candidates(raw);
    for slice in candidates {
        if let Ok(parsed) = serde_json::from_str::<Vec<ProposedEvolution>>(slice) {
            let valid: Vec<ProposedEvolution> = parsed
                .into_iter()
                .filter(|p| !p.title.trim().is_empty() && !p.content.trim().is_empty())
                .take(MAX_PROPOSALS_PER_REFLECT)
                .collect();
            if !valid.is_empty() {
                return valid;
            }
        }
    }
    Vec::new()
}

fn extract_json_array_candidates(raw: &str) -> Vec<&str> {
    let mut slices = Vec::new();
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        slices.push(trimmed);
    }

    // Extract any ```...``` fenced blocks (preferring ```json).
    let mut rest = raw;
    while let Some(start) = rest.find("```") {
        let after_ticks = &rest[start + 3..];
        let body_start = after_ticks.find('\n').map(|i| i + 1).unwrap_or(0);
        let body = &after_ticks[body_start..];
        if let Some(end) = body.find("```") {
            let block = body[..end].trim();
            if !block.is_empty() {
                slices.push(block);
            }
            rest = &body[end + 3..];
        } else {
            break;
        }
    }

    // Fallback: outermost `[` .. `]` span in raw text.
    if let (Some(first_l), Some(last_r)) = (raw.find('['), raw.rfind(']'))
        && first_l < last_r
    {
        slices.push(raw[first_l..=last_r].trim());
    }

    slices
}

/// Returns the opening and closing ACE delta markers for `candidate_id`.
pub fn ace_delta_markers(candidate_id: Uuid) -> (String, String) {
    let sid = short_id(candidate_id);
    (
        format!("<!-- hespa:evo:{sid} -->"),
        format!("<!-- /hespa:evo:{sid} -->"),
    )
}

/// Appends (or replaces in place if already present) an ACE-delimited incremental block
/// without touching any other content in `existing`.
pub fn append_ace_delta_to_text(
    existing: &str,
    candidate_id: Uuid,
    title: &str,
    content: &str,
) -> String {
    let (start_marker, end_marker) = ace_delta_markers(candidate_id);
    let clean_title = title.trim();
    let clean_content = content.trim();
    let block = format!("{start_marker}\n### {clean_title}\n{clean_content}\n{end_marker}");

    // If the exact marker block already exists, replace only that span in place.
    if let Some(start_idx) = existing.find(&start_marker)
        && let Some(rel_end) = existing[start_idx..].find(&end_marker)
    {
        let end_idx = start_idx + rel_end + end_marker.len();
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..start_idx]);
        out.push_str(&block);
        out.push_str(&existing[end_idx..]);
        return out;
    }

    if existing.trim().is_empty() {
        return format!("{block}\n");
    }

    let trimmed_end = existing.trim_end_matches('\n');
    format!("{trimmed_end}\n\n{block}\n")
}

/// Every complete ACE delta block in `text`, in order, as `(start marker, block)`.
pub fn ace_delta_blocks(text: &str) -> Vec<(String, String)> {
    const OPEN: &str = "<!-- hespa:evo:";
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(OPEN) {
        let start = cursor + rel;
        let after = &text[start + OPEN.len()..];
        let Some(id_len) = after.find(" -->") else {
            break;
        };
        let id = &after[..id_len];
        let start_marker = format!("{OPEN}{id} -->");
        let end_marker = format!("<!-- /hespa:evo:{id} -->");
        match text[start..].find(&end_marker) {
            Some(rel_end) if !id.is_empty() && !id.contains(char::is_whitespace) => {
                let end = start + rel_end + end_marker.len();
                out.push((start_marker, text[start..end].to_owned()));
                cursor = end;
            }
            _ => cursor = start + OPEN.len(),
        }
    }
    out
}

/// Appends to `target` every ACE delta block of `source` that `target` does not have yet
/// (matched by start marker). Returns `None` when nothing is missing.
pub fn merge_ace_deltas(target: &str, source: &str) -> Option<String> {
    let missing: Vec<String> = ace_delta_blocks(source)
        .into_iter()
        .filter(|(marker, _)| !target.contains(marker.as_str()))
        .map(|(_, block)| block)
        .collect();
    if missing.is_empty() {
        return None;
    }
    let mut out = target.trim_end_matches('\n').to_owned();
    for block in missing {
        if out.is_empty() {
            out = block;
        } else {
            out.push_str("\n\n");
            out.push_str(&block);
        }
    }
    out.push('\n');
    Some(out)
}

/// Surgically removes ONLY the ACE-delimited block for `candidate_id`, preserving
/// every other line and block in `existing` losslessly.
pub fn remove_ace_delta_from_text(existing: &str, candidate_id: Uuid) -> (String, bool) {
    let (start_marker, end_marker) = ace_delta_markers(candidate_id);
    let Some(start_idx) = existing.find(&start_marker) else {
        return (existing.to_owned(), false);
    };
    let Some(rel_end) = existing[start_idx..].find(&end_marker) else {
        return (existing.to_owned(), false);
    };
    let mut end_idx = start_idx + rel_end + end_marker.len();
    if existing[end_idx..].starts_with('\n') {
        end_idx += 1;
    }

    let before = &existing[..start_idx];
    let after = &existing[end_idx..];

    let combined = if before.is_empty() {
        after.trim_start_matches('\n').to_owned()
    } else if after.is_empty() {
        let trimmed = before.trim_end_matches('\n');
        if trimmed.is_empty() {
            String::new()
        } else {
            format!("{trimmed}\n")
        }
    } else {
        let before_clean = before.trim_end_matches('\n');
        let after_clean = after.trim_start_matches('\n');
        if before_clean.is_empty() {
            after_clean.to_owned()
        } else if after_clean.is_empty() {
            format!("{before_clean}\n")
        } else {
            format!("{before_clean}\n\n{after_clean}")
        }
    };

    (combined, true)
}

/// Parses a `subject | predicate | object` memory triple with clean fallback.
pub fn parse_memory_triple(
    content: &str,
    fallback_subject: &str,
    fallback_predicate: &str,
) -> (String, String, String) {
    let parts: Vec<&str> = content.split('|').map(str::trim).collect();
    if parts.len() >= 3
        && !parts[0].is_empty()
        && !parts[1].is_empty()
        && !parts[2..].join(" | ").trim().is_empty()
    {
        return (
            parts[0].to_owned(),
            parts[1].to_owned(),
            parts[2..].join(" | ").trim().to_owned(),
        );
    }
    (
        fallback_subject.trim().to_owned(),
        fallback_predicate.trim().to_owned(),
        content.trim().to_owned(),
    )
}

fn build_reflection_prompt(
    bot_name: &str,
    engine_name: &str,
    episodes: &[FrictionEpisode],
    existing_titles: &[String],
) -> String {
    let mut prompt = format!(
        "You are an ACE/GEPA Reflective Evolution Curator for Hespa bot `{bot_name}` (engine: {engine_name}).\n\
         Analyze the verbatim execution friction episodes below and propose at most {MAX_PROPOSALS_PER_REFLECT} \
         concrete, atomic, falsifiable improvements grounded strictly in these traces.\n\n\
         Allowed `artifact_kind` values:\n\
         - `skill`: reusable portable SKILL.md procedure (use clear Markdown instructions)\n\
         - `context_delta`: short incremental project rule appended to the bot's persona file (never a full rewrite)\n\
         - `memory_fact`: durable triple formatted as `subject | predicate | object`\n\n"
    );

    if !existing_titles.is_empty() {
        prompt.push_str("Existing evolved candidates (do not duplicate):\n");
        for t in existing_titles.iter().take(20) {
            prompt.push_str(&format!("- {t}\n"));
        }
        prompt.push('\n');
    }

    prompt.push_str("Verbatim friction episodes:\n");
    for (idx, ep) in episodes.iter().enumerate() {
        let tool = ep.tool_name.as_deref().unwrap_or("none");
        prompt.push_str(&format!(
            "{}. [{} | occurrences={} | tool={} | session={}]\n   Error: {}\n   Recovery: {}\n",
            idx + 1,
            ep.kind.as_str(),
            ep.occurrences,
            tool,
            short_id(ep.session_id),
            ep.error_summary,
            ep.recovery_summary
        ));
    }

    prompt.push_str(
        "\nRespond ONLY with a valid JSON array (no extra prose) matching:\n\
         [{\"artifact_kind\":\"skill\"|\"context_delta\"|\"memory_fact\",\"title\":\"...\",\"content\":\"...\",\"hypothesis\":\"...\"}]\n",
    );
    prompt
}

fn summarize_episodes_evidence(episodes: &[FrictionEpisode]) -> String {
    let parts: Vec<String> = episodes
        .iter()
        .take(5)
        .map(|ep| {
            let tool = ep
                .tool_name
                .as_deref()
                .map(|t| format!(" ({t})"))
                .unwrap_or_default();
            format!(
                "{}{tool} x{}: {}",
                ep.kind.as_str(),
                ep.occurrences,
                truncate_chars(&ep.error_summary, 80)
            )
        })
        .collect();
    format!(
        "Mined from {} friction episode(s): {}",
        episodes.len(),
        parts.join("; ")
    )
}

/// Input specification for proposing a Layer-A evolution candidate.
#[derive(Debug, Clone)]
pub struct ProposeEvolutionSpec<'a> {
    pub bot_id: Uuid,
    pub source_session_id: Option<Uuid>,
    pub artifact_kind: EvolutionArtifactKind,
    pub title: &'a str,
    pub content: &'a str,
    pub hypothesis: &'a str,
    pub evidence_summary: &'a str,
}

impl SessionManager {
    /// Runs Layer-A reflective evolution for `bot_id`:
    /// 1. Mines deterministic friction episodes (0 LLM tokens).
    /// 2. Loads up to 10 unconsumed episodes; returns cleanly with 0 LLM calls if none exist.
    /// 3. Runs one bounded read-only (`PermissionMode::Plan`) reflection turn.
    /// 4. Persists up to 3 atomic `EvolutionCandidate`s, marks episodes consumed, posts Inbox notice.
    pub async fn evolve_bot(&self, bot_id: Uuid) -> Result<Vec<EvolutionCandidate>, ManagerError> {
        let bot = self.store.get_bot(bot_id)?;

        // Always mine fresh friction first (0 LLM tokens).
        let _ = self.mine_friction(Some(bot_id))?;

        let episodes =
            self.store
                .list_evolution_episodes(Some(bot_id), true, MAX_EPISODES_PER_REFLECT)?;
        if episodes.is_empty() {
            // Verify-First invariant: never spawn an LLM or invent ungrounded skills.
            return Ok(Vec::new());
        }

        let existing_titles: Vec<String> = self
            .store
            .list_evolution_candidates(Some(bot_id))?
            .into_iter()
            .map(|c| c.title)
            .collect();
        let prompt = build_reflection_prompt(
            &bot.name,
            bot.engine.display_name(),
            &episodes,
            &existing_titles,
        );

        let bot_sandbox = self
            .store
            .get_bot_sandbox(bot.id)
            .unwrap_or(BotSandboxConfig {
                bot_id: bot.id,
                mode: SandboxMode::Off,
                image: None,
                network_none: false,
            });
        let default_image = self.default_sandbox_image().await;
        let sandbox_image = bot_sandbox.image.or(default_image);

        let config = LaunchConfig {
            acp: bot.acp.clone(),
            extra_env: Vec::new(),
            engine: bot.engine,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from(&bot.workspace_path),
            model: bot.model.clone(),
            effort: bot.effort,
            auth_mode: bot.auth_mode.clone(),
            permissions: PermissionMode::Plan,
            mcp_config_path: None,
            append_system_prompt: Some(
                "Read-only reflective evolution turn. Return ONLY the requested JSON array; do not edit files."
                    .to_owned(),
            ),
            sandbox: bot_sandbox.mode,
            sandbox_image,
            sandbox_network_none: bot_sandbox.network_none,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        };

        let (handle, mut rx) = self.engine_factory.spawn(config).await?;
        if let Err(err) = handle.send_user_message(Uuid::new_v4(), &prompt).await {
            let _ = handle.stop().await;
            return Err(ManagerError::Engine(err));
        }

        let collected = timeout(REFLECT_TURN_TIMEOUT, async {
            let mut texts: Vec<String> = Vec::new();
            let mut result_text: Option<String> = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    EventPayload::AssistantText { text, .. } => {
                        if !text.trim().is_empty() {
                            texts.push(text.trim().to_owned());
                        }
                    }
                    EventPayload::TurnComplete {
                        result_text: rt,
                        is_error,
                        ..
                    } => {
                        result_text = rt;
                        if is_error && texts.is_empty() {
                            return Err(result_text
                                .unwrap_or_else(|| "evolution reflection turn failed".to_owned()));
                        }
                        break;
                    }
                    EventPayload::Error { message } => return Err(message),
                    _ => {}
                }
            }
            if !texts.is_empty() {
                Ok(texts.join("\n"))
            } else {
                Ok(result_text.unwrap_or_default())
            }
        })
        .await;

        let _ = handle.stop().await;

        let raw_output = match collected {
            Ok(Ok(text)) => text,
            Ok(Err(err_msg)) => return Err(ManagerError::Evolution(err_msg)),
            Err(_) => {
                return Err(ManagerError::Evolution(format!(
                    "evolution reflection turn timed out after {}s",
                    REFLECT_TURN_TIMEOUT.as_secs()
                )));
            }
        };

        let proposals = parse_reflection_proposals(&raw_output);
        let evidence_summary = summarize_episodes_evidence(&episodes);
        let source_session_id = episodes.first().map(|e| e.session_id);
        let now = Utc::now();

        let auto_confirm = self.auto_confirm_evolution();
        let mut created = Vec::new();
        for prop in proposals {
            let kind = EvolutionArtifactKind::parse_str(&prop.artifact_kind);
            let hypothesis = if prop.hypothesis.trim().is_empty() {
                format!("Addresses mined friction for `{}`", bot.name)
            } else {
                prop.hypothesis.trim().to_owned()
            };
            let candidate = EvolutionCandidate {
                id: Uuid::new_v4(),
                bot_id,
                parent_candidate_id: None,
                artifact_kind: kind,
                title: truncate_chars(prop.title.trim(), 120),
                content: prop.content.trim().to_owned(),
                hypothesis,
                evidence_summary: evidence_summary.clone(),
                source_session_id,
                status: EvolutionCandidateStatus::Candidate,
                pareto_status: ParetoStatus::Unmeasured,
                library_item_id: None,
                promoted_fact_id: None,
                uses: 0,
                clean_turns: 0,
                error_turns: 0,
                avg_retries: 0.0,
                created_at: now,
                updated_at: now,
            };
            let saved = self.store.insert_evolution_candidate(&candidate)?;
            self.broadcast(DaemonBroadcast::EvolutionCandidateUpdated(saved.clone()));
            let final_candidate = if auto_confirm {
                match self.promote_evolution_candidate(saved.id) {
                    Ok(promoted) => promoted,
                    Err(err) => {
                        tracing::warn!(
                            candidate_id = %saved.id,
                            bot_id = %bot_id,
                            error = %err,
                            "auto-confirm promotion failed for evolution candidate; keeping as Candidate"
                        );
                        saved
                    }
                }
            } else {
                saved
            };
            created.push(final_candidate);
        }

        let episode_ids: Vec<Uuid> = episodes.iter().map(|e| e.id).collect();
        self.store.mark_episodes_consumed(&episode_ids)?;

        if !created.is_empty() {
            let titles: Vec<String> = created
                .iter()
                .map(|c| format!("[{}] {}", c.artifact_kind.as_str(), c.title))
                .collect();
            let promoted_count = created
                .iter()
                .filter(|c| c.status == EvolutionCandidateStatus::Active)
                .count();
            let (inbox_title, inbox_summary) = if promoted_count > 0 {
                let headline = format!(
                    "Evolution: auto-promoted {promoted_count} item(s) for {} (1-click rollback available)",
                    bot.name
                );
                let summary = format!(
                    "{headline}\nMined from {} friction episode(s):\n- {}\nGEPA Pareto auto-rollback monitors active items for regressions.",
                    episodes.len(),
                    titles.join("\n- ")
                );
                (headline, summary)
            } else {
                (
                    format!("Evolution: {} proposal(s) for {}", created.len(), bot.name),
                    format!(
                        "Proposed from {} mined friction episode(s):\n- {}\nReview and promote in Evolution.",
                        episodes.len(),
                        titles.join("\n- ")
                    ),
                )
            };
            let _ = self.add_postfach(bot_id, source_session_id, &inbox_title, &inbox_summary);
        }

        self.record_audit(
            Some(bot_id),
            source_session_id,
            "evolution_reflect",
            &format!(
                "reflected on {} friction episodes -> {} candidate(s)",
                episodes.len(),
                created.len()
            ),
        );
        self.broadcast_evolution_summary();

        Ok(created)
    }

    /// Creates a manual or MCP-proposed Layer-A candidate (stored as `Candidate`,
    /// never auto-activated — awaits human review & promotion).
    pub fn propose_evolution_candidate(
        &self,
        spec: &ProposeEvolutionSpec<'_>,
    ) -> Result<EvolutionCandidate, ManagerError> {
        let bot = self.store.get_bot(spec.bot_id)?;
        let clean_title = spec.title.trim();
        let clean_content = spec.content.trim();
        if clean_title.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "evolution candidate title cannot be empty".to_owned(),
            )));
        }
        if clean_content.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "evolution candidate content cannot be empty".to_owned(),
            )));
        }

        let clean_hyp = if spec.hypothesis.trim().is_empty() {
            format!("Proposed improvement for `{}`", bot.name)
        } else {
            spec.hypothesis.trim().to_owned()
        };
        let clean_ev = if spec.evidence_summary.trim().is_empty() {
            "Proposed during interactive session".to_owned()
        } else {
            spec.evidence_summary.trim().to_owned()
        };

        let now = Utc::now();
        let candidate = EvolutionCandidate {
            id: Uuid::new_v4(),
            bot_id: spec.bot_id,
            parent_candidate_id: None,
            artifact_kind: spec.artifact_kind,
            title: truncate_chars(clean_title, 120),
            content: clean_content.to_owned(),
            hypothesis: clean_hyp,
            evidence_summary: clean_ev,
            source_session_id: spec.source_session_id,
            status: EvolutionCandidateStatus::Candidate,
            pareto_status: ParetoStatus::Unmeasured,
            library_item_id: None,
            promoted_fact_id: None,
            uses: 0,
            clean_turns: 0,
            error_turns: 0,
            avg_retries: 0.0,
            created_at: now,
            updated_at: now,
        };

        let saved = self.store.insert_evolution_candidate(&candidate)?;
        self.broadcast(DaemonBroadcast::EvolutionCandidateUpdated(saved.clone()));
        self.broadcast_evolution_summary();

        // With auto-confirm the caller promotes right away and notifies with the outcome.
        if !self.auto_confirm_evolution() {
            self.notify_evolution_proposal(&saved);
        }
        self.record_audit(
            Some(spec.bot_id),
            spec.source_session_id,
            "evolution_propose",
            &format!(
                "proposed [{}] `{}` ({})",
                saved.artifact_kind.as_str(),
                saved.title,
                saved.id
            ),
        );
        Ok(saved)
    }

    /// Inbox item for a proposed candidate: "review and promote" while it awaits review,
    /// "promoted, roll back if wrong" once it is active.
    pub(crate) fn notify_evolution_proposal(&self, candidate: &EvolutionCandidate) {
        let bot_name = self
            .store
            .get_bot(candidate.bot_id)
            .map(|b| b.name)
            .unwrap_or_else(|_| short_id(candidate.bot_id));
        let (title, next) = if candidate.status == EvolutionCandidateStatus::Active {
            (
                format!("Evolution: promoted {}", candidate.title),
                "Promoted automatically (auto-confirm is on); roll it back in Evolution if it is wrong.",
            )
        } else {
            (
                format!("Evolution Proposal: {}", candidate.title),
                "Review and promote in Evolution.",
            )
        };
        let _ = self.add_postfach(
            candidate.bot_id,
            candidate.source_session_id,
            &title,
            &format!(
                "Bot `{bot_name}` proposed [{}] `{}`.\nHypothesis: {}\n{next}",
                candidate.artifact_kind.as_str(),
                candidate.title,
                candidate.hypothesis
            ),
        );
    }

    /// Promotes a Layer-A `EvolutionCandidate` to `Active`:
    /// - `Skill`: creates a `LibraryItemKind::Skill`, assigns to `bot_id`, syncs workspace skills.
    /// - `ContextDelta`: appends an ACE-delimited incremental block to the bot's persona file.
    /// - `MemoryFact`: parses `subject | predicate | object` and saves as `Confirmed` in `memory.db`.
    pub fn promote_evolution_candidate(
        &self,
        candidate_id: Uuid,
    ) -> Result<EvolutionCandidate, ManagerError> {
        let candidate = self.store.get_evolution_candidate(candidate_id)?;
        let bot = self.store.get_bot(candidate.bot_id)?;

        let mut next_lib_id = candidate.library_item_id;

        match candidate.artifact_kind {
            EvolutionArtifactKind::Skill => {
                let item_id = if let Some(existing_id) = candidate.library_item_id
                    && self.store.get_library_item(existing_id).is_ok()
                {
                    existing_id
                } else {
                    let base_name = candidate.title.trim();
                    let spec = CreateLibraryItemSpec {
                        kind: LibraryItemKind::Skill,
                        name: base_name.to_owned(),
                        description: truncate_chars(&candidate.hypothesis, 200),
                        content: candidate.content.clone(),
                    };
                    let item = match self.create_library_item(&spec) {
                        Ok(it) => it,
                        Err(_) => {
                            let unique_spec = CreateLibraryItemSpec {
                                name: format!("{base_name} ({})", short_id(candidate.id)),
                                ..spec
                            };
                            self.create_library_item(&unique_spec)?
                        }
                    };
                    item.id
                };
                self.store
                    .assign_library_item(candidate.bot_id, item_id, true)?;
                self.sync_bot_workspace_library(candidate.bot_id)?;
                next_lib_id = Some(item_id);
            }
            EvolutionArtifactKind::ContextDelta => {
                let ws = Path::new(&bot.workspace_path);
                fs::create_dir_all(ws)?;
                let persona_path = ws.join(persona_filename(bot.engine));
                let existing = if persona_path.exists() {
                    fs::read_to_string(&persona_path)?
                } else {
                    String::new()
                };
                // Context rules only go into persona files Hespa manages, never into a
                // project's own CLAUDE.md / AGENTS.md (no Hespa blocks).
                if crate::db::is_unmanaged_persona_text(
                    &existing,
                    &self.store.shared_user_md_path(),
                ) {
                    return Err(ManagerError::Evolution(format!(
                        "`{}` in the bot's workspace is the project's own file (it has no Hespa persona region), so Hespa does not write context rules into it; add the rule by hand or give the bot its own workspace",
                        persona_path.display()
                    )));
                }
                let updated = append_ace_delta_to_text(
                    &existing,
                    candidate.id,
                    &candidate.title,
                    &candidate.content,
                );
                fs::write(&persona_path, updated)?;
            }
            EvolutionArtifactKind::MemoryFact => {
                let (subject, predicate, object) =
                    parse_memory_triple(&candidate.content, &bot.name, &candidate.title);
                let outcome = self.remember_memory(&RememberFactSpec {
                    bot_id: Some(candidate.bot_id),
                    subject,
                    predicate,
                    object,
                    valid_from: None,
                    source_session_id: candidate.source_session_id,
                    source_seq: None,
                    epistemic: EpistemicState::Confirmed,
                    base_salience: Some(0.8),
                })?;
                // The fact this promotion created (a rollback invalidates only that one);
                // `None` when the fact already existed.
                self.store.set_evolution_candidate_promoted_fact(
                    candidate_id,
                    (!outcome.deduplicated).then_some(outcome.fact.id),
                )?;
            }
        }

        let updated = self.store.update_evolution_candidate_state(
            candidate_id,
            EvolutionCandidateStatus::Active,
            None,
            Some(next_lib_id),
        )?;
        self.broadcast(DaemonBroadcast::EvolutionCandidateUpdated(updated.clone()));
        self.broadcast_evolution_summary();
        self.record_audit(
            Some(candidate.bot_id),
            candidate.source_session_id,
            "evolution_promote",
            &format!(
                "promoted [{}] `{}` ({})",
                updated.artifact_kind.as_str(),
                updated.title,
                updated.id
            ),
        );
        Ok(updated)
    }

    /// Marks a Layer-A candidate as `Rejected`.
    pub fn reject_evolution_candidate(
        &self,
        candidate_id: Uuid,
    ) -> Result<EvolutionCandidate, ManagerError> {
        let updated = self.store.update_evolution_candidate_state(
            candidate_id,
            EvolutionCandidateStatus::Rejected,
            None,
            None,
        )?;
        self.broadcast(DaemonBroadcast::EvolutionCandidateUpdated(updated.clone()));
        self.broadcast_evolution_summary();
        self.record_audit(
            Some(updated.bot_id),
            updated.source_session_id,
            "evolution_reject",
            &format!("rejected candidate `{}` ({})", updated.title, updated.id),
        );
        Ok(updated)
    }

    /// Manually rolls back a Layer-A candidate to `Retired`, detaching any materialized
    /// skill or removing ONLY its delimited ACE context block.
    pub fn rollback_evolution_candidate(
        &self,
        candidate_id: Uuid,
    ) -> Result<EvolutionCandidate, ManagerError> {
        self.rollback_evolution_candidate_inner(candidate_id, None, false)
    }

    /// Automatically rolls back a regressed `Active` candidate (`ParetoStatus::Regressed`),
    /// detaching its artifact and posting an Inbox notice explaining why.
    pub(crate) fn auto_rollback_regressed_candidate(
        &self,
        candidate_id: Uuid,
    ) -> Result<EvolutionCandidate, ManagerError> {
        self.rollback_evolution_candidate_inner(candidate_id, Some(ParetoStatus::Regressed), true)
    }

    fn rollback_evolution_candidate_inner(
        &self,
        candidate_id: Uuid,
        override_pareto: Option<ParetoStatus>,
        is_auto_regression: bool,
    ) -> Result<EvolutionCandidate, ManagerError> {
        let candidate = self.store.get_evolution_candidate(candidate_id)?;
        let bot = self.store.get_bot(candidate.bot_id)?;

        match candidate.artifact_kind {
            EvolutionArtifactKind::Skill => {
                if let Some(item_id) = candidate.library_item_id {
                    let _ = self
                        .store
                        .assign_library_item(candidate.bot_id, item_id, false);
                    let _ = self.sync_bot_workspace_library(candidate.bot_id);
                }
            }
            EvolutionArtifactKind::ContextDelta => {
                // Every persona file: an engine switch may have left copies in another one.
                let ws = Path::new(&bot.workspace_path);
                let mut removed = false;
                for name in all_persona_filenames() {
                    let persona_path = ws.join(name);
                    if persona_path.exists()
                        && let Ok(existing) = fs::read_to_string(&persona_path)
                    {
                        let (stripped, changed) =
                            remove_ace_delta_from_text(&existing, candidate.id);
                        if changed {
                            fs::write(&persona_path, stripped)?;
                            removed = true;
                        }
                    }
                }
                // The block's markers were edited away (or the file replaced): the rule may
                // still be in the persona, so say so instead of reporting a clean rollback.
                if !removed && candidate.status == EvolutionCandidateStatus::Active {
                    let _ = self.add_postfach(
                        candidate.bot_id,
                        candidate.source_session_id,
                        &format!("Evolution: remove `{}` by hand", candidate.title),
                        &format!(
                            "Rolled back [context_delta] `{}` on bot `{}`, but its block was not found in the persona files of `{}` (its `<!-- hespa:evo:… -->` markers were removed or edited). If the rule is still there, delete it by hand.",
                            candidate.title,
                            bot.name,
                            ws.display()
                        ),
                    );
                }
            }
            EvolutionArtifactKind::MemoryFact => match candidate.promoted_fact_id {
                // The fact the promotion created; facts that existed before stay.
                Some(fact_id) => {
                    let _ =
                        self.invalidate_memory(fact_id, Some("Evolution candidate rolled back"));
                }
                // Not promoted, the fact already existed, or promoted by an older version:
                // only a fact of this bot from the candidate's own session can be the
                // promoted one.
                None if candidate.status == EvolutionCandidateStatus::Active => {
                    let (subject, predicate, object) =
                        parse_memory_triple(&candidate.content, &bot.name, &candidate.title);
                    if let Ok(facts) = self.list_memory(Some(candidate.bot_id), false, 200) {
                        for fact in facts.0 {
                            if fact.bot_id == Some(candidate.bot_id)
                                && candidate.source_session_id.is_some()
                                && fact.source_session_id == candidate.source_session_id
                                && fact.subject == subject
                                && fact.predicate == predicate
                                && fact.object == object
                            {
                                let _ = self.invalidate_memory(
                                    fact.id,
                                    Some("Evolution candidate rolled back"),
                                );
                            }
                        }
                    }
                }
                None => {}
            },
        }

        let updated = self.store.update_evolution_candidate_state(
            candidate_id,
            EvolutionCandidateStatus::Retired,
            override_pareto,
            None,
        )?;
        self.broadcast(DaemonBroadcast::EvolutionCandidateUpdated(updated.clone()));
        self.broadcast_evolution_summary();

        if is_auto_regression {
            let pct = clean_rate(&candidate) * 100.0;
            let _ = self.add_postfach(
                candidate.bot_id,
                candidate.source_session_id,
                &format!("Evolution Auto-Rollback: {}", candidate.title),
                &format!(
                    "Automatically retired [{}] `{}` on bot `{}` after regression: \
                     clean rate {:.0}% ({}/{} turns, avg retries {:.2}). Artifact was cleanly detached.",
                    candidate.artifact_kind.as_str(),
                    candidate.title,
                    bot.name,
                    pct,
                    candidate.clean_turns,
                    candidate.uses,
                    candidate.avg_retries,
                ),
            );
            self.record_audit(
                Some(candidate.bot_id),
                candidate.source_session_id,
                "evolution_auto_rollback",
                &format!(
                    "auto-rolled back regressed [{}] `{}` (clean_rate={:.2}, uses={})",
                    candidate.artifact_kind.as_str(),
                    candidate.title,
                    clean_rate(&candidate),
                    candidate.uses,
                ),
            );
        } else {
            self.record_audit(
                Some(candidate.bot_id),
                candidate.source_session_id,
                "evolution_rollback",
                &format!(
                    "rolled back [{}] `{}` ({})",
                    candidate.artifact_kind.as_str(),
                    candidate.title,
                    candidate.id
                ),
            );
        }

        Ok(updated)
    }
}

impl SessionManager {
    /// Copies the bot's evolved context deltas from the previous engine's persona file
    /// into the new engine's file after an engine switch (blocks already present are
    /// kept; the old file is not modified). Returns how many blocks were copied.
    pub(crate) fn migrate_ace_deltas_on_engine_switch(
        &self,
        bot: &hespa_proto::Bot,
        previous_engine: hespa_proto::EngineKind,
    ) -> Result<usize, ManagerError> {
        let old_name = persona_filename(previous_engine);
        let new_name = persona_filename(bot.engine);
        if old_name == new_name {
            return Ok(0);
        }
        let ws = Path::new(&bot.workspace_path);
        let Ok(source) = fs::read_to_string(ws.join(old_name)) else {
            return Ok(0);
        };
        let target_path = ws.join(new_name);
        let target = fs::read_to_string(&target_path).unwrap_or_default();
        if crate::db::is_unmanaged_persona_text(&target, &self.store.shared_user_md_path()) {
            return Ok(0);
        }
        let before = ace_delta_blocks(&target).len();
        let Some(merged) = merge_ace_deltas(&target, &source) else {
            return Ok(0);
        };
        let copied = ace_delta_blocks(&merged).len().saturating_sub(before);
        fs::write(&target_path, merged)?;
        Ok(copied)
    }
}
