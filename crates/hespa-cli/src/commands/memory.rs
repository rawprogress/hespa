use super::*;

#[derive(Debug, Subcommand)]
pub enum MemoryAction {
    List {
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 40)]
        limit: u32,
    },
    Recall {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: u32,
    },
    /// Record a bi-temporal fact: either 3 args (`<subject> <predicate> <object>`)
    /// or a single note (`"<free text>"` or `"<subject> | <predicate> | <object>"`).
    /// The fact is shared across all bots unless `--bot` names the bot it belongs to
    /// (like `/remember` in a bot's conversation and the scope picker in the TUI and Web).
    Remember {
        /// Subject (in 3-arg form) or full note / `"subject | predicate | object"` (in 1-arg form).
        subject: String,
        /// Predicate (required when passing a 3-arg triple; omit for a free-text note).
        predicate: Option<String>,
        /// Object value (required when passing a 3-arg triple).
        object: Option<String>,
        #[arg(long)]
        inferred: bool,
        /// Bot name or id the fact belongs to (default: shared across all bots).
        #[arg(long)]
        bot: Option<String>,
    },
    Confirm {
        /// Fact id or unique id prefix (as `memory list` shows it).
        id: String,
    },
    Invalidate {
        /// Fact id or unique id prefix (as `memory list` shows it).
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    History {
        subject: String,
        #[arg(long)]
        predicate: Option<String>,
    },
    /// Forget a fact. Without `--hard` the fact is invalidated (history is kept); with
    /// `--hard` it is permanently deleted together with its whole history.
    Forget {
        /// Fact id or unique id prefix (as `memory list` shows it).
        id: String,
        /// Permanently delete the fact, every version it superseded or was superseded
        /// by, its access log, embeddings and audit mentions. Cannot be undone.
        #[arg(long)]
        hard: bool,
        /// Skip the interactive confirmation of `--hard`.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Reason recorded for a soft forget.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Export memory as JSON (lossless) or Markdown.
    Export {
        #[arg(long, value_enum, default_value_t = CliMemoryExportFormat::Json)]
        format: CliMemoryExportFormat,
        /// Include invalidated (historical) facts.
        #[arg(long)]
        all: bool,
        /// Only one bot's scope (plus global facts), by name or id.
        #[arg(long)]
        bot: Option<String>,
        /// Write to this file instead of stdout.
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
    },
    /// Show contradicting, low-confidence and stale facts (what the `memory_review`
    /// routine posts to the Inbox).
    Review {
        /// Only one bot's scope (plus global facts), by name or id.
        #[arg(long)]
        bot: Option<String>,
    },
    /// Compact the access log now (also runs daily in the daemon).
    Compact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliMemoryExportFormat {
    Json,
    #[value(alias = "md")]
    Markdown,
}

impl From<CliMemoryExportFormat> for MemoryExportFormat {
    fn from(value: CliMemoryExportFormat) -> Self {
        match value {
            CliMemoryExportFormat::Json => Self::Json,
            CliMemoryExportFormat::Markdown => Self::Markdown,
        }
    }
}

/// A fact id, or a unique prefix of one (the 8 characters `memory list` prints).
async fn resolve_fact_id(ws: &mut crate::client::WsStream, reference: &str) -> Result<Uuid> {
    if let Ok(id) = Uuid::parse_str(reference.trim()) {
        return Ok(id);
    }
    send_frame(
        ws,
        &ClientFrame::ListMemory {
            bot_id: None,
            include_invalidated: true,
            limit: u32::MAX,
        },
    )
    .await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::MemoryList { facts, .. } => {
                let ids: Vec<Uuid> = facts.iter().map(|f| f.id).collect();
                return crate::commands_v04::resolve_id_prefix(reference, &ids, "memory fact");
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

pub async fn run_memory_command(url: &str, action: MemoryAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        MemoryAction::List { all, limit } => {
            send_frame(
                &mut ws,
                &ClientFrame::ListMemory {
                    bot_id: None,
                    include_invalidated: all,
                    limit,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryList { facts, stats } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "stats": stats,
                                "facts": facts,
                            }))?
                        );
                        return Ok(());
                    }
                    println!(
                        "Memory: {} active ({} confirmed, {} inferred) · {} invalidated · {} recalls ({} log rows)",
                        stats.active_facts,
                        stats.confirmed_facts,
                        stats.inferred_facts,
                        stats.invalidated_facts,
                        stats.total_recalls,
                        stats.access_log_rows
                    );
                    if let Some(line) = embeddings_status_line(stats.embeddings.as_ref()) {
                        println!("{line}");
                    }
                    for f in facts {
                        let mark = if f.valid_until.is_some() {
                            "✕"
                        } else if f.epistemic == EpistemicState::Confirmed {
                            "✓"
                        } else {
                            "~"
                        };
                        let source = f.source_session_id.map_or_else(String::new, |sid| {
                            let short = &sid.to_string()[..8];
                            match f.source_seq {
                                Some(seq) => format!(", source {short}#{seq}"),
                                None => format!(", source {short}"),
                            }
                        });
                        println!(
                            "{mark} {}  {} · {} → {}  (from {}, accesses={}{source})",
                            &f.id.to_string()[..8],
                            f.subject,
                            f.predicate,
                            f.object,
                            f.valid_from.format("%Y-%m-%d"),
                            f.access_count
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Recall { query, limit } => {
            send_frame(
                &mut ws,
                &ClientFrame::RecallMemory {
                    query,
                    bot_id: None,
                    as_of: None,
                    limit,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryRecalled { hits, .. } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&hits)?);
                    } else if hits.is_empty() {
                        println!("No matching active facts.");
                    } else {
                        for h in hits {
                            println!(
                                "[score={:.2} act={:.2} hop={} {}] {} · {} → {}",
                                h.score,
                                h.activation,
                                h.hop_distance,
                                h.fact.epistemic.as_str(),
                                h.fact.subject,
                                h.fact.predicate,
                                h.fact.object
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Remember {
            subject,
            predicate,
            object,
            inferred,
            bot,
        } => {
            let (subject, predicate, object) = parse_cli_remember_args(subject, predicate, object)?;
            let bot = match bot.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                Some(name) => Some(crate::client::find_bot_by_name_or_id(&mut ws, name).await?),
                None => None,
            };
            let epistemic = if inferred {
                EpistemicState::Inferred
            } else {
                EpistemicState::Confirmed
            };
            send_frame(
                &mut ws,
                &ClientFrame::RememberMemory {
                    spec: RememberFactSpec {
                        bot_id: bot.as_ref().map(|b| b.id),
                        subject,
                        predicate,
                        object,
                        valid_from: None,
                        source_session_id: None,
                        source_seq: None,
                        epistemic,
                        base_salience: None,
                    },
                },
            )
            .await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::MemoryUpdated { .. })
            })
            .await?
            {
                ServerFrame::MemoryUpdated { fact } => {
                    println!(
                        "Stored fact {} ({} · {} → {}, {}; {}).",
                        fact.id,
                        fact.subject,
                        fact.predicate,
                        fact.object,
                        fact.epistemic.as_str(),
                        bot.as_ref()
                            .map_or_else(|| "shared".to_owned(), |b| format!("bot {}", b.name))
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Confirm { id } => {
            let id = resolve_fact_id(&mut ws, &id).await?;
            send_frame(&mut ws, &ClientFrame::ConfirmMemory { fact_id: id }).await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::MemoryUpdated { .. })
            })
            .await?
            {
                ServerFrame::MemoryUpdated { fact } => {
                    println!(
                        "Confirmed fact {} ({} · {} → {}).",
                        fact.id, fact.subject, fact.predicate, fact.object
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Invalidate { id, reason } => {
            let id = resolve_fact_id(&mut ws, &id).await?;
            send_frame(
                &mut ws,
                &ClientFrame::InvalidateMemory {
                    fact_id: id,
                    reason,
                },
            )
            .await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::MemoryUpdated { .. })
            })
            .await?
            {
                ServerFrame::MemoryUpdated { fact } => {
                    println!("Invalidated fact {}.", fact.id);
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        MemoryAction::Forget {
            id,
            hard,
            yes,
            reason,
        } => {
            let id = resolve_fact_id(&mut ws, &id).await?;
            if !hard {
                send_frame(
                    &mut ws,
                    &ClientFrame::InvalidateMemory {
                        fact_id: id,
                        reason,
                    },
                )
                .await?;
                loop {
                    match crate::client::recv_matching(&mut ws, |f| {
                        matches!(f, ServerFrame::MemoryUpdated { .. })
                    })
                    .await?
                    {
                        ServerFrame::MemoryUpdated { fact } if fact.id == id => {
                            println!(
                                "Invalidated fact {} (history kept; `--hard` deletes it permanently).",
                                fact.id
                            );
                            break;
                        }
                        ServerFrame::Error { message, .. } => bail!("{message}"),
                        _ => {}
                    }
                }
                return Ok(());
            }
            if !yes && !confirm_hard_forget(id)? {
                println!("Aborted; nothing was deleted.");
                return Ok(());
            }
            send_frame(
                &mut ws,
                &ClientFrame::ForgetMemory {
                    fact_id: id,
                    confirm: true,
                },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::MemoryForgotten { .. })
                })
                .await?
                {
                    ServerFrame::MemoryForgotten { fact_ids } if fact_ids.contains(&id) => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&fact_ids)?);
                        } else {
                            println!(
                                "Permanently deleted {} fact(s) incl. history.",
                                fact_ids.len()
                            );
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        MemoryAction::Export {
            format,
            all,
            bot,
            output,
        } => {
            let bot_id = match bot {
                Some(name) => Some(
                    crate::client::find_bot_by_name_or_id(&mut ws, &name)
                        .await?
                        .id,
                ),
                None => None,
            };
            send_frame(
                &mut ws,
                &ClientFrame::ExportMemory {
                    bot_id,
                    include_invalidated: all,
                    format: format.into(),
                },
            )
            .await?;
            let export = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::MemoryExported { export } => break export,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            match output {
                Some(path) => {
                    std::fs::write(&path, export.content.as_bytes())
                        .with_context(|| format!("writing {}", path.display()))?;
                    eprintln!(
                        "Exported {} facts to {}.",
                        export.fact_count,
                        path.display()
                    );
                }
                None => print!("{}", export.content),
            }
        }
        MemoryAction::Review { bot } => {
            let bot_id = match bot {
                Some(name) => Some(
                    crate::client::find_bot_by_name_or_id(&mut ws, &name)
                        .await?
                        .id,
                ),
                None => None,
            };
            send_frame(&mut ws, &ClientFrame::ReviewMemory { bot_id }).await?;
            let report = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::MemoryReview { report } => break report,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{}", report.summary_line());
                for item in &report.items {
                    println!(
                        "{:<14} {}  {} · {} → {}  ({})",
                        item.reason.label(),
                        item.fact.id,
                        item.fact.subject,
                        item.fact.predicate,
                        item.fact.object,
                        item.detail
                    );
                }
                if !report.items.is_empty() {
                    println!(
                        "Keep: `hespa memory confirm <id>` · outdated: `hespa memory forget <id>` · delete: `hespa memory forget <id> --hard`"
                    );
                }
            }
        }
        MemoryAction::Compact => {
            send_frame(&mut ws, &ClientFrame::CompactMemory).await?;
            let report = loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::MemoryCompacted { report } => break report,
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            println!(
                "Compacted the access log: {} rows folded into {} facts' summaries.",
                report.rows_removed, report.facts_compacted
            );
        }
        MemoryAction::History { subject, predicate } => {
            send_frame(&mut ws, &ClientFrame::MemoryHistory { subject, predicate }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::MemoryHistoryResult { facts, .. } => {
                    for f in facts {
                        let until = f.valid_until.map_or_else(
                            || "present".to_owned(),
                            |t| t.format("%Y-%m-%d %H:%M").to_string(),
                        );
                        println!(
                            "[{} → {}] {} · {} → {} ({})",
                            f.valid_from.format("%Y-%m-%d %H:%M"),
                            until,
                            f.subject,
                            f.predicate,
                            f.object,
                            f.epistemic.as_str()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
    Ok(())
}

/// `Embeddings: 120/130 facts (nomic-embed-text)` when embeddings are enabled.
pub(super) fn embeddings_status_line(status: Option<&MemoryEmbeddingStatus>) -> Option<String> {
    let status = status.filter(|s| s.enabled)?;
    let mut line = format!(
        "Embeddings: {}/{} facts ({})",
        status.embedded_facts,
        status.embedded_facts + status.pending_facts,
        status.model.as_deref().unwrap_or("?")
    );
    if let Some(err) = &status.last_error {
        line.push_str(&format!(" · last error: {err}"));
    }
    Some(line)
}

/// Asks for `forget` on a terminal; refuses on non-interactive stdin (use `--yes`).
pub(super) fn confirm_hard_forget(id: Uuid) -> Result<bool> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        bail!("refusing to delete without confirmation on a non-interactive terminal; pass --yes");
    }
    print!(
        "Permanently delete fact {id} and its whole history (index, access log, embeddings, audit mentions)? This cannot be undone. Type `forget` to confirm: "
    );
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim() == "forget")
}

pub(super) fn parse_cli_remember_args(
    subject: String,
    predicate: Option<String>,
    object: Option<String>,
) -> Result<(String, String, String)> {
    match (predicate, object) {
        (Some(p), Some(o)) => {
            let s = subject.trim().to_owned();
            let p = p.trim().to_owned();
            let o = o.trim().to_owned();
            if s.is_empty() || p.is_empty() || o.is_empty() {
                bail!("subject, predicate, and object must all be non-empty");
            }
            Ok((s, p, o))
        }
        (None, None) => {
            let trimmed = subject.trim();
            if trimmed.is_empty() {
                bail!(
                    "note must be non-empty — use `hespa memory remember \"<note>\"` \
                     or `hespa memory remember <subject> <predicate> <object>`"
                );
            }
            if trimmed.contains('|') {
                let mut parts = trimmed.splitn(3, '|').map(str::trim);
                if let (Some(s), Some(p), Some(o)) = (parts.next(), parts.next(), parts.next())
                    && !s.is_empty()
                    && !p.is_empty()
                    && !o.is_empty()
                {
                    return Ok((s.to_owned(), p.to_owned(), o.to_owned()));
                }
                bail!(
                    "pipe syntax requires 3 non-empty parts: `\"<subject> | <predicate> | <object>\"`"
                );
            }
            Ok(("user".to_owned(), "note".to_owned(), trimmed.to_owned()))
        }
        _ => bail!(
            "provide either 1 note (`hespa memory remember \"<note>\"`) \
             or 3 arguments (`hespa memory remember <subject> <predicate> <object>`)"
        ),
    }
}
