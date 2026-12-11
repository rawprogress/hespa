//! CLI subcommands for Hespa Evolution (Scientific Recursive Self-Improvement):
//! - Layer A (ACE / GEPA / Memento-Skills): friction mining, reflective skill & context
//!   evolution, candidate promotion, rejection, and rollback.
//! - Layer B (DGM / HGM / SICA): archive-based Git-worktree code evolution campaigns,
//!   generation stepping, and variant management.

use anyhow::{Result, bail};
use clap::Subcommand;
use hespa_proto::{
    ClientFrame, CreateEvolutionCampaignSpec, DEFAULT_EVOLUTION_MAX_GENERATIONS, EvolutionCampaign,
    EvolutionCandidate, EvolutionSummary, EvolutionVariant, FrictionEpisode, ServerFrame,
};
use serde_json::json;
use uuid::Uuid;

use crate::client::{connect_and_hello, find_bot_by_name_or_id, recv_frame, send_frame};

#[derive(Debug, Subcommand)]
pub enum EvolveAction {
    /// Show Layer-A skills/friction episodes and Layer-B campaigns/frontier variants.
    Status,
    /// Deterministically mine execution-trace friction episodes (0 LLM tokens).
    Mine {
        /// Optional bot name or UUID to scope mining to.
        #[arg(long)]
        bot: Option<String>,
    },
    /// Run a Layer-A reflective evolution cycle for a bot.
    Run {
        /// Bot name or UUID to evolve.
        #[arg(long)]
        bot: String,
    },
    /// Approve and promote a Layer-A evolution candidate into active skills/context.
    Approve { candidate_id: Uuid },
    /// Reject a pending Layer-A evolution candidate.
    Reject { candidate_id: Uuid },
    /// Roll back an active Layer-A evolved candidate.
    Rollback { candidate_id: Uuid },
    /// Manage Layer-B archive-based code evolution campaigns (DGM / HGM).
    Campaign {
        #[command(subcommand)]
        action: EvolveCampaignAction,
    },
    /// Manage archived Layer-B Git-worktree code variants.
    Variant {
        #[command(subcommand)]
        action: EvolveVariantAction,
    },
}

#[derive(Debug, Subcommand)]
pub enum EvolveCampaignAction {
    /// List Layer-B evolution campaigns and their archived variants.
    List,
    /// Create a new Layer-B archive-based code evolution campaign.
    Create {
        /// Campaign name.
        #[arg(long)]
        name: String,

        /// Bot name or UUID executing mutation steps.
        #[arg(long)]
        bot: String,

        /// Evolutionary optimization objective.
        #[arg(long)]
        objective: String,

        /// Mandatory immutable external evaluator command (must exit 0 to pass).
        #[arg(long = "eval")]
        eval_cmd: String,

        /// Optional Git repository path (defaults to the bot's workspace).
        #[arg(long = "repo")]
        repo_path: Option<String>,

        /// Relative path prefixes protected against reward hacking (repeatable).
        #[arg(long = "protect")]
        protected_paths: Vec<String>,

        /// Maximum evolutionary generations for this campaign.
        #[arg(long, default_value_t = DEFAULT_EVOLUTION_MAX_GENERATIONS)]
        max_generations: u32,
    },
    /// Run one evolutionary generation step (HGM parent selection -> worktree mutation -> eval).
    Step { campaign_id: Uuid },
    /// Delete a Layer-B evolution campaign.
    Delete { campaign_id: Uuid },
}

#[derive(Debug, Subcommand)]
pub enum EvolveVariantAction {
    /// Discard an archived Git-worktree variant.
    Discard { variant_id: Uuid },
}

struct EvolutionSnapshotData {
    episodes: Vec<FrictionEpisode>,
    candidates: Vec<EvolutionCandidate>,
    campaigns: Vec<EvolutionCampaign>,
    variants: Vec<EvolutionVariant>,
    summary: EvolutionSummary,
}

async fn recv_evolution_snapshot(
    ws: &mut crate::client::WsStream,
) -> Result<EvolutionSnapshotData> {
    loop {
        match recv_frame(ws).await? {
            ServerFrame::EvolutionSnapshot {
                episodes,
                candidates,
                campaigns,
                variants,
                summary,
            } => {
                return Ok(EvolutionSnapshotData {
                    episodes,
                    candidates,
                    campaigns,
                    variants,
                    summary,
                });
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

fn print_candidate_row(c: &EvolutionCandidate) {
    let clean_pct = if c.uses > 0 {
        format!(
            "{:.0}% clean ({} uses)",
            (f64::from(c.clean_turns) / f64::from(c.uses)) * 100.0,
            c.uses
        )
    } else {
        "unmeasured".to_owned()
    };
    println!(
        "  {} [{}] [{}] [{}] {} — {}",
        c.id,
        c.artifact_kind.as_str(),
        c.status.as_str(),
        c.pareto_status.as_str().to_ascii_uppercase(),
        c.title,
        clean_pct,
    );
}

fn print_variant_row(v: &EvolutionVariant) {
    let frontier = if v.pareto_frontier { " FRONTIER" } else { "" };
    println!(
        "    {} gen {} [{}]{} score={:.3} cmp={:.3} {}ms branch={} — {}",
        v.id,
        v.generation,
        v.status.as_str(),
        frontier,
        v.score,
        v.cmp_score,
        v.duration_ms,
        v.branch_name,
        v.hypothesis,
    );
}

fn print_evolution_status(snap: &EvolutionSnapshotData) {
    println!(
        "Evolution Summary: {} open friction | {} pending | {} active skills | {} retired | {} campaigns | {} passed ({} frontier)",
        snap.summary.open_episodes,
        snap.summary.pending_candidates,
        snap.summary.active_skills,
        snap.summary.retired_skills,
        snap.summary.campaigns_count,
        snap.summary.passed_variants,
        snap.summary.frontier_variants,
    );

    println!(
        "\nLayer A · Skills & Context Candidates ({}):",
        snap.candidates.len()
    );
    if snap.candidates.is_empty() {
        println!("  (none — run `hespa evolve mine` then `hespa evolve run --bot <name>`)");
    } else {
        for c in &snap.candidates {
            print_candidate_row(c);
        }
    }

    println!(
        "\nLayer A · Mined Friction Episodes ({}):",
        snap.episodes.len()
    );
    if snap.episodes.is_empty() {
        println!("  (none)");
    } else {
        for ep in &snap.episodes {
            let state = if ep.consumed { "consumed" } else { "open" };
            let tool = ep.tool_name.as_deref().unwrap_or("-");
            println!(
                "  {} [{}] [{}] tool={} x{} — {}",
                ep.id,
                ep.kind.as_str(),
                state,
                tool,
                ep.occurrences,
                ep.error_summary,
            );
        }
    }

    println!(
        "\nLayer B · Code Archive Campaigns ({}):",
        snap.campaigns.len()
    );
    print_campaigns_and_variants(&snap.campaigns, &snap.variants);
}

fn print_campaigns_and_variants(campaigns: &[EvolutionCampaign], variants: &[EvolutionVariant]) {
    if campaigns.is_empty() {
        println!("  (none — create one with `hespa evolve campaign create ...`)");
        return;
    }
    for camp in campaigns {
        println!(
            "  {} [{}] {} (gen {}/{}) eval=`{}`",
            camp.id,
            camp.status.as_str(),
            camp.name,
            camp.current_generation,
            camp.max_generations,
            camp.eval_cmd,
        );
        let camp_variants: Vec<&EvolutionVariant> = variants
            .iter()
            .filter(|v| v.campaign_id == camp.id)
            .collect();
        if camp_variants.is_empty() {
            println!(
                "    (no variants yet — run `hespa evolve campaign step {}`)",
                camp.id
            );
        } else {
            for v in camp_variants {
                print_variant_row(v);
            }
        }
    }
}

pub async fn run_evolve_command(url: &str, action: EvolveAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        EvolveAction::Status => {
            send_frame(&mut ws, &ClientFrame::ListEvolution).await?;
            let snap = recv_evolution_snapshot(&mut ws).await?;
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "summary": snap.summary,
                        "episodes": snap.episodes,
                        "candidates": snap.candidates,
                        "campaigns": snap.campaigns,
                        "variants": snap.variants,
                    }))?
                );
            } else {
                print_evolution_status(&snap);
            }
        }
        EvolveAction::Mine { bot } => {
            let bot_id = match bot {
                Some(ref name_or_id) => Some(find_bot_by_name_or_id(&mut ws, name_or_id).await?.id),
                None => None,
            };
            send_frame(&mut ws, &ClientFrame::MineFriction { bot_id }).await?;
            let snap = recv_evolution_snapshot(&mut ws).await?;
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "summary": snap.summary,
                        "episodes": snap.episodes,
                    }))?
                );
            } else {
                println!(
                    "Mined friction traces: {} open episodes ({} total).",
                    snap.summary.open_episodes,
                    snap.episodes.len()
                );
            }
        }
        EvolveAction::Run { bot } => {
            let target_bot = find_bot_by_name_or_id(&mut ws, &bot).await?;
            send_frame(
                &mut ws,
                &ClientFrame::EvolveBot {
                    bot_id: target_bot.id,
                },
            )
            .await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::EvolutionCandidateUpdated { candidate } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&candidate)?);
                        } else {
                            println!("Proposed candidate for bot `{}`:", target_bot.name);
                            print_candidate_row(&candidate);
                        }
                        break;
                    }
                    ServerFrame::EvolutionSnapshot {
                        episodes,
                        candidates,
                        campaigns,
                        variants,
                        summary,
                    } => {
                        if json_output {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&json!({
                                    "summary": summary,
                                    "episodes": episodes,
                                    "candidates": candidates,
                                    "campaigns": campaigns,
                                    "variants": variants,
                                }))?
                            );
                        } else {
                            println!(
                                "Evolution cycle finished for `{}`: {} pending candidates, {} active skills.",
                                target_bot.name, summary.pending_candidates, summary.active_skills
                            );
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        EvolveAction::Approve { candidate_id } => {
            send_frame(
                &mut ws,
                &ClientFrame::PromoteEvolutionCandidate { candidate_id },
            )
            .await?;
            handle_candidate_mutation_reply(&mut ws, candidate_id, "Promoted", json_output).await?;
        }
        EvolveAction::Reject { candidate_id } => {
            send_frame(
                &mut ws,
                &ClientFrame::RejectEvolutionCandidate { candidate_id },
            )
            .await?;
            handle_candidate_mutation_reply(&mut ws, candidate_id, "Rejected", json_output).await?;
        }
        EvolveAction::Rollback { candidate_id } => {
            send_frame(
                &mut ws,
                &ClientFrame::RollbackEvolutionCandidate { candidate_id },
            )
            .await?;
            handle_candidate_mutation_reply(&mut ws, candidate_id, "Rolled back", json_output)
                .await?;
        }
        EvolveAction::Campaign { action } => match action {
            EvolveCampaignAction::List => {
                send_frame(&mut ws, &ClientFrame::ListEvolution).await?;
                let snap = recv_evolution_snapshot(&mut ws).await?;
                if json_output {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "campaigns": snap.campaigns,
                            "variants": snap.variants,
                        }))?
                    );
                } else {
                    println!("Evolution Campaigns ({}):", snap.campaigns.len());
                    print_campaigns_and_variants(&snap.campaigns, &snap.variants);
                }
            }
            EvolveCampaignAction::Create {
                name,
                bot,
                objective,
                eval_cmd,
                repo_path,
                protected_paths,
                max_generations,
            } => {
                let target_bot = find_bot_by_name_or_id(&mut ws, &bot).await?;
                let spec = CreateEvolutionCampaignSpec {
                    name: name.clone(),
                    bot_id: target_bot.id,
                    repo_path,
                    objective,
                    eval_cmd,
                    protected_paths,
                    max_generations,
                };
                send_frame(&mut ws, &ClientFrame::CreateEvolutionCampaign { spec }).await?;
                let snap = recv_evolution_snapshot(&mut ws).await?;
                let created = snap.campaigns.iter().find(|c| c.name == name);
                if json_output {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "campaign": created,
                            "summary": snap.summary,
                        }))?
                    );
                } else if let Some(camp) = created {
                    println!(
                        "Created campaign `{}` ({}) for bot `{}` [eval=`{}`].",
                        camp.name, camp.id, target_bot.name, camp.eval_cmd
                    );
                } else {
                    println!("Created campaign `{name}` for bot `{}`.", target_bot.name);
                }
            }
            EvolveCampaignAction::Step { campaign_id } => {
                send_frame(&mut ws, &ClientFrame::StepEvolutionCampaign { campaign_id }).await?;
                loop {
                    match recv_frame(&mut ws).await? {
                        ServerFrame::EvolutionVariantUpdated { variant }
                            if variant.campaign_id == campaign_id =>
                        {
                            if json_output {
                                println!("{}", serde_json::to_string_pretty(&variant)?);
                            } else {
                                println!("Completed evolution step for campaign {campaign_id}:");
                                print_variant_row(&variant);
                            }
                            break;
                        }
                        ServerFrame::EvolutionSnapshot {
                            campaigns,
                            variants,
                            summary,
                            ..
                        } => {
                            if json_output {
                                println!(
                                    "{}",
                                    serde_json::to_string_pretty(&json!({
                                        "summary": summary,
                                        "campaigns": campaigns,
                                        "variants": variants,
                                    }))?
                                );
                            } else {
                                println!(
                                    "Evolution step updated campaign {campaign_id} ({} passed, {} frontier).",
                                    summary.passed_variants, summary.frontier_variants
                                );
                            }
                            break;
                        }
                        ServerFrame::Error { message, .. } => bail!("{message}"),
                        _ => {}
                    }
                }
            }
            EvolveCampaignAction::Delete { campaign_id } => {
                send_frame(
                    &mut ws,
                    &ClientFrame::DeleteEvolutionCampaign { campaign_id },
                )
                .await?;
                let snap = recv_evolution_snapshot(&mut ws).await?;
                if json_output {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "deleted_campaign_id": campaign_id,
                            "summary": snap.summary,
                        }))?
                    );
                } else {
                    println!("Deleted evolution campaign {campaign_id}.");
                }
            }
        },
        EvolveAction::Variant { action } => match action {
            EvolveVariantAction::Discard { variant_id } => {
                send_frame(
                    &mut ws,
                    &ClientFrame::DiscardEvolutionVariant { variant_id },
                )
                .await?;
                loop {
                    match crate::client::recv_matching(&mut ws, |f| {
                        matches!(
                            f,
                            ServerFrame::EvolutionVariantUpdated { .. }
                                | ServerFrame::EvolutionSnapshot { .. }
                        )
                    })
                    .await?
                    {
                        ServerFrame::EvolutionVariantUpdated { variant }
                            if variant.id == variant_id =>
                        {
                            if json_output {
                                println!("{}", serde_json::to_string_pretty(&variant)?);
                            } else {
                                println!(
                                    "Discarded variant {} (branch {}).",
                                    variant.id, variant.branch_name
                                );
                            }
                            break;
                        }
                        ServerFrame::EvolutionSnapshot { summary, .. } => {
                            if json_output {
                                println!(
                                    "{}",
                                    serde_json::to_string_pretty(&json!({
                                        "discarded_variant_id": variant_id,
                                        "summary": summary,
                                    }))?
                                );
                            } else {
                                println!("Discarded variant {variant_id}.");
                            }
                            break;
                        }
                        ServerFrame::Error { message, .. } => bail!("{message}"),
                        _ => {}
                    }
                }
            }
        },
    }
    Ok(())
}

async fn handle_candidate_mutation_reply(
    ws: &mut crate::client::WsStream,
    candidate_id: Uuid,
    verb: &str,
    json_output: bool,
) -> Result<()> {
    loop {
        match recv_frame(ws).await? {
            ServerFrame::EvolutionCandidateUpdated { candidate }
                if candidate.id == candidate_id =>
            {
                if json_output {
                    println!("{}", serde_json::to_string_pretty(&candidate)?);
                } else {
                    println!(
                        "{verb} candidate `{}` ({}) -> {}.",
                        candidate.title,
                        candidate.id,
                        candidate.status.as_str()
                    );
                }
                return Ok(());
            }
            ServerFrame::EvolutionSnapshot {
                candidates,
                summary,
                ..
            } => {
                let found = candidates.iter().find(|c| c.id == candidate_id);
                if json_output {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "candidate": found,
                            "summary": summary,
                        }))?
                    );
                } else if let Some(c) = found {
                    println!(
                        "{verb} candidate `{}` ({}) -> {}.",
                        c.title,
                        c.id,
                        c.status.as_str()
                    );
                } else {
                    println!("{verb} candidate {candidate_id}.");
                }
                return Ok(());
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}
