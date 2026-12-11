//! Keyboard handler for `Modal::Evolution` (Layer A: ACE/GEPA skills & friction +
//! Layer B: DGM/HGM archive-based code evolution).

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent};
use hespa_proto::{
    ClientFrame, CreateEvolutionCampaignSpec, DEFAULT_EVOLUTION_MAX_GENERATIONS,
    EvolutionArtifactKind, EvolutionCampaign, EvolutionCampaignStatus, EvolutionCandidate,
    EvolutionCandidateStatus, EvolutionVariant, EvolutionVariantStatus, ParetoStatus,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::app::{AppState, EvolutionArchiveRow, EvolutionTab, Modal};

/// Handles key presses inside `Modal::Evolution`.
pub(super) async fn handle_evolution_modal_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let creating = matches!(state.modal, Modal::Evolution { creating: true, .. });
    if creating {
        handle_create_campaign_form_key(key, state, client_tx).await;
        return;
    }

    let (tab, selected) = match &state.modal {
        Modal::Evolution { tab, selected, .. } => (*tab, *selected),
        _ => return,
    };

    let row_count = match tab {
        EvolutionTab::Skills => state.evolution_candidates.len(),
        EvolutionTab::Archive => state.evolution_archive_rows().len(),
        EvolutionTab::Friction => state.evolution_episodes.len(),
    };

    match key.code {
        // Tab switching: 1/2/3, Tab/BackTab, Left/Right
        KeyCode::Char('1') => set_evolution_tab(state, EvolutionTab::Skills),
        KeyCode::Char('2') => set_evolution_tab(state, EvolutionTab::Archive),
        KeyCode::Char('3') => set_evolution_tab(state, EvolutionTab::Friction),
        KeyCode::Tab | KeyCode::Right => set_evolution_tab(state, tab.next()),
        KeyCode::BackTab | KeyCode::Left => set_evolution_tab(state, tab.prev()),

        // Row navigation
        KeyCode::Up | KeyCode::Char('k') => {
            if let Modal::Evolution { selected, .. } = &mut state.modal {
                *selected = selected.saturating_sub(1);
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if row_count > 0
                && let Modal::Evolution { selected, .. } = &mut state.modal
                && *selected + 1 < row_count
            {
                *selected += 1;
            }
        }

        // `m`: Mine friction traces
        KeyCode::Char('m') => {
            if state.demo_mode {
                state.status_banner = Some(format!(
                    "Mined friction traces: {} open episodes (demo)",
                    state.evolution_summary.open_episodes
                ));
            } else if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::MineFriction { bot_id: None }).await;
                state.status_banner = Some("Mining execution friction traces…".to_owned());
            }
        }

        // `e`: Run Layer-A reflective evolution for active bot
        KeyCode::Char('e') => {
            let Some(bot) = state.active_bot().cloned() else {
                state.status_banner = Some("Select a bot first".to_owned());
                return;
            };
            if state.demo_mode {
                let now = Utc::now();
                let cand = EvolutionCandidate {
                    id: Uuid::new_v4(),
                    bot_id: bot.id,
                    parent_candidate_id: None,
                    artifact_kind: EvolutionArtifactKind::Skill,
                    title: format!("{}-trace-guardrail", bot.name),
                    content: "# Trace Guardrail\n\nVerify tests and lints cleanly before concluding turns.".to_owned(),
                    hypothesis: "Synthesized from open execution friction traces (demo).".to_owned(),
                    evidence_summary: format!("Mined from recent sessions on @{}", bot.name),
                    source_session_id: state.selected_session_id,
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
                state.evolution_candidates.insert(0, cand);
                state.recompute_evolution_summary();
                set_evolution_tab(state, EvolutionTab::Skills);
                state.status_banner = Some(format!("Proposed candidate for @{} (demo)", bot.name));
            } else if let Some(tx) = client_tx {
                let _ = tx.send(ClientFrame::EvolveBot { bot_id: bot.id }).await;
                state.status_banner = Some(format!("Evolving @{}…", bot.name));
            }
        }

        // `a`: Promote selected Layer-A candidate
        KeyCode::Char('a') if tab == EvolutionTab::Skills => {
            let idx = selected.min(state.evolution_candidates.len().saturating_sub(1));
            let Some(cand_id) = state.evolution_candidates.get(idx).map(|c| c.id) else {
                return;
            };
            if state.demo_mode {
                if let Some(c) = state.evolution_candidates.get_mut(idx) {
                    c.status = EvolutionCandidateStatus::Active;
                    c.pareto_status = ParetoStatus::Frontier;
                    c.updated_at = Utc::now();
                    let title = c.title.clone();
                    state.recompute_evolution_summary();
                    state.status_banner = Some(format!("Promoted `{title}` → active"));
                }
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::PromoteEvolutionCandidate {
                        candidate_id: cand_id,
                    })
                    .await;
                state.status_banner = Some("Promoting candidate…".to_owned());
            }
        }

        // `x`: Reject selected Layer-A candidate
        KeyCode::Char('x') if tab == EvolutionTab::Skills => {
            let idx = selected.min(state.evolution_candidates.len().saturating_sub(1));
            let Some(cand_id) = state.evolution_candidates.get(idx).map(|c| c.id) else {
                return;
            };
            if state.demo_mode {
                if let Some(c) = state.evolution_candidates.get_mut(idx) {
                    c.status = EvolutionCandidateStatus::Rejected;
                    c.updated_at = Utc::now();
                    let title = c.title.clone();
                    state.recompute_evolution_summary();
                    state.status_banner = Some(format!("Rejected `{title}`"));
                }
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::RejectEvolutionCandidate {
                        candidate_id: cand_id,
                    })
                    .await;
                state.status_banner = Some("Rejecting candidate…".to_owned());
            }
        }

        // `r`: Roll back selected active Layer-A candidate
        KeyCode::Char('r') if tab == EvolutionTab::Skills => {
            let idx = selected.min(state.evolution_candidates.len().saturating_sub(1));
            let Some(cand_id) = state.evolution_candidates.get(idx).map(|c| c.id) else {
                return;
            };
            if state.demo_mode {
                if let Some(c) = state.evolution_candidates.get_mut(idx) {
                    c.status = EvolutionCandidateStatus::Retired;
                    c.updated_at = Utc::now();
                    let title = c.title.clone();
                    state.recompute_evolution_summary();
                    state.status_banner = Some(format!("Rolled back `{title}` → retired"));
                }
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::RollbackEvolutionCandidate {
                        candidate_id: cand_id,
                    })
                    .await;
                state.status_banner = Some("Rolling back candidate…".to_owned());
            }
        }

        // `c`: Toggle auto-confirm for Layer-A Evolution
        KeyCode::Char('c') => {
            let next = !state.auto_confirm_evolution;
            state.auto_confirm_evolution = next;
            if !state.demo_mode
                && let Some(tx) = client_tx
            {
                let _ = tx
                    .send(ClientFrame::SetAutoConfirm {
                        memory: state.auto_confirm_memory,
                        evolution: next,
                    })
                    .await;
            }
            state.status_banner = Some(if next {
                "Evolution auto-confirm: ON".to_owned()
            } else {
                "Evolution auto-confirm: OFF".to_owned()
            });
        }

        // `n`: Toggle inline New Campaign form (switches to Archive tab)
        KeyCode::Char('n') => {
            if let Modal::Evolution {
                tab: modal_tab,
                creating,
                focus,
                ..
            } = &mut state.modal
            {
                *modal_tab = EvolutionTab::Archive;
                *creating = true;
                *focus = 0;
            }
        }

        // `s`: Run one HGM generation step on selected campaign (or parent campaign of selected variant)
        KeyCode::Char('s') if tab == EvolutionTab::Archive => {
            let rows = state.evolution_archive_rows();
            let idx = selected.min(rows.len().saturating_sub(1));
            let campaign_id = rows.get(idx).map(|row| match row {
                EvolutionArchiveRow::Campaign(cid) => *cid,
                EvolutionArchiveRow::Variant { campaign_id, .. } => *campaign_id,
            });
            let Some(cid) = campaign_id else {
                state.status_banner =
                    Some("No campaign selected — press `n` to create one".to_owned());
                return;
            };
            if state.demo_mode {
                if let Some(camp) = state.evolution_campaigns.iter_mut().find(|c| c.id == cid) {
                    let next_gen = camp.current_generation + 1;
                    camp.current_generation = next_gen;
                    camp.updated_at = Utc::now();
                    let camp_name = camp.name.clone();
                    let var = EvolutionVariant {
                        id: Uuid::new_v4(),
                        campaign_id: cid,
                        parent_variant_id: state
                            .evolution_variants
                            .iter()
                            .find(|v| v.campaign_id == cid && v.pareto_frontier)
                            .map(|v| v.id),
                        generation: next_gen,
                        branch_name: format!("hespa/evo/{camp_name}-gen-{next_gen}"),
                        worktree_path: format!("~/hespa/worktrees/evo-{camp_name}-gen-{next_gen}"),
                        commit_sha: Some(format!("e0{next_gen:05x}")),
                        hypothesis: "HGM child mutation exploring faster index lookup (demo)."
                            .to_owned(),
                        diff_summary: "src/lib.rs (+12/-5)".to_owned(),
                        eval_passed: true,
                        score: 0.96,
                        duration_ms: 3890,
                        pareto_frontier: true,
                        cmp_score: 0.97,
                        status: EvolutionVariantStatus::Passed,
                        eval_output: "all checks passed (demo)".to_owned(),
                        created_at: Utc::now(),
                    };
                    state.evolution_variants.insert(0, var);
                    state.recompute_evolution_summary();
                    state.status_banner =
                        Some(format!("Completed gen {next_gen} on `{camp_name}` (demo)"));
                }
            } else if let Some(tx) = client_tx {
                let _ = tx
                    .send(ClientFrame::StepEvolutionCampaign { campaign_id: cid })
                    .await;
                state.status_banner = Some("Running evolutionary generation step…".to_owned());
            }
        }

        // `d`: Discard selected variant OR delete selected campaign
        KeyCode::Char('d') if tab == EvolutionTab::Archive => {
            let rows = state.evolution_archive_rows();
            let idx = selected.min(rows.len().saturating_sub(1));
            let Some(row) = rows.get(idx).copied() else {
                return;
            };
            match row {
                EvolutionArchiveRow::Variant { variant_id, .. } => {
                    if state.demo_mode {
                        if let Some(v) = state
                            .evolution_variants
                            .iter_mut()
                            .find(|v| v.id == variant_id)
                        {
                            v.status = EvolutionVariantStatus::Discarded;
                            v.pareto_frontier = false;
                            let branch = v.branch_name.clone();
                            state.recompute_evolution_summary();
                            state.status_banner = Some(format!("Discarded variant `{branch}`"));
                        }
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::DiscardEvolutionVariant { variant_id })
                            .await;
                        state.status_banner = Some("Discarding variant…".to_owned());
                    }
                }
                EvolutionArchiveRow::Campaign(campaign_id) => {
                    if state.demo_mode {
                        state.evolution_campaigns.retain(|c| c.id != campaign_id);
                        state
                            .evolution_variants
                            .retain(|v| v.campaign_id != campaign_id);
                        state.recompute_evolution_summary();
                        if let Modal::Evolution { selected, .. } = &mut state.modal {
                            *selected = 0;
                        }
                        state.status_banner = Some("Deleted campaign (demo)".to_owned());
                    } else if let Some(tx) = client_tx {
                        let _ = tx
                            .send(ClientFrame::DeleteEvolutionCampaign { campaign_id })
                            .await;
                        state.status_banner = Some("Deleting campaign…".to_owned());
                    }
                }
            }
        }
        _ => {}
    }
}

async fn handle_create_campaign_form_key(
    key: KeyEvent,
    state: &mut AppState,
    client_tx: Option<&mpsc::Sender<ClientFrame>>,
) {
    let mut should_submit = false;
    if let Modal::Evolution {
        name,
        objective,
        eval_cmd,
        protected_paths,
        focus,
        ..
    } = &mut state.modal
    {
        match key.code {
            KeyCode::Tab | KeyCode::Down => {
                *focus = (*focus + 1) % 4;
            }
            KeyCode::BackTab | KeyCode::Up => {
                *focus = (*focus + 3) % 4;
            }
            KeyCode::Enter => {
                should_submit = true;
            }
            KeyCode::Backspace => match *focus {
                0 => {
                    name.pop();
                }
                1 => {
                    objective.pop();
                }
                2 => {
                    eval_cmd.pop();
                }
                _ => {
                    protected_paths.pop();
                }
            },
            KeyCode::Char(c) => match *focus {
                0 => name.push(c),
                1 => objective.push(c),
                2 => eval_cmd.push(c),
                _ => protected_paths.push(c),
            },
            _ => {}
        }
    }

    if !should_submit {
        return;
    }

    let Some(bot) = state.active_bot().cloned() else {
        state.status_banner = Some("Select a bot first".to_owned());
        return;
    };

    let (name_val, obj_val, eval_val, prot_vec) = match &state.modal {
        Modal::Evolution {
            name,
            objective,
            eval_cmd,
            protected_paths,
            ..
        } => {
            let n = name.trim().to_owned();
            let o = objective.trim().to_owned();
            let e = eval_cmd.trim().to_owned();
            let p: Vec<String> = protected_paths
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            (n, o, e, p)
        }
        _ => return,
    };

    if name_val.is_empty() || obj_val.is_empty() || eval_val.is_empty() {
        state.status_banner = Some("Name, objective, and eval command are required".to_owned());
        return;
    }

    let spec = CreateEvolutionCampaignSpec {
        name: name_val.clone(),
        bot_id: bot.id,
        repo_path: None,
        objective: obj_val.clone(),
        eval_cmd: eval_val.clone(),
        protected_paths: prot_vec.clone(),
        max_generations: DEFAULT_EVOLUTION_MAX_GENERATIONS,
    };

    if state.demo_mode {
        let now = Utc::now();
        state.evolution_campaigns.insert(
            0,
            EvolutionCampaign {
                id: Uuid::new_v4(),
                name: name_val.clone(),
                bot_id: bot.id,
                repo_path: bot.workspace_path,
                objective: obj_val,
                eval_cmd: eval_val,
                protected_paths: prot_vec,
                max_generations: DEFAULT_EVOLUTION_MAX_GENERATIONS,
                current_generation: 0,
                status: EvolutionCampaignStatus::Idle,
                created_at: now,
                updated_at: now,
            },
        );
        state.recompute_evolution_summary();
        state.status_banner = Some(format!("Created campaign `{name_val}` (demo)"));
    } else if let Some(tx) = client_tx {
        let _ = tx.send(ClientFrame::CreateEvolutionCampaign { spec }).await;
        state.status_banner = Some(format!("Creating campaign `{name_val}`…"));
    }

    if let Modal::Evolution {
        tab,
        selected,
        creating,
        name,
        objective,
        eval_cmd,
        protected_paths,
        focus,
    } = &mut state.modal
    {
        *tab = EvolutionTab::Archive;
        *selected = 0;
        *creating = false;
        name.clear();
        objective.clear();
        eval_cmd.clear();
        protected_paths.clear();
        *focus = 0;
    }
}

fn set_evolution_tab(state: &mut AppState, next_tab: EvolutionTab) {
    if let Modal::Evolution { tab, selected, .. } = &mut state.modal {
        *tab = next_tab;
        *selected = 0;
    }
}
