use super::*;

#[derive(Debug, Subcommand)]
pub enum KnowledgeAction {
    /// List shared/KNOWLEDGE docs and, when `[knowledge] vault_path` is set, vault notes.
    List,
    /// Search shared docs and the read-only vault.
    Search { query: String },
    /// Print one document (`name` or `vault:Folder/Note.md`).
    Show { name: String },
    /// Save a shared/KNOWLEDGE doc from a file (vault notes are never written). An
    /// existing doc is only replaced with `--overwrite`.
    Save {
        name: String,
        file: PathBuf,
        /// Replace a doc that already has this name.
        #[arg(long)]
        overwrite: bool,
    },
    /// Delete a shared/KNOWLEDGE doc (vault notes are never deleted).
    Delete { name: String },
}

pub async fn run_knowledge_command(url: &str, action: KnowledgeAction) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        KnowledgeAction::List => {
            send_frame(&mut ws, &ClientFrame::ListKnowledge).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeList { docs } => {
                    if docs.is_empty() {
                        println!("No knowledge docs yet.");
                    } else {
                        for d in docs {
                            if d.source.is_shared() {
                                println!(
                                    "{:<24} {} bytes  updated {}",
                                    d.name,
                                    d.content.len(),
                                    d.updated_at.format("%Y-%m-%d %H:%M")
                                );
                            } else {
                                println!(
                                    "{:<24} read-only  updated {}",
                                    d.name,
                                    d.updated_at.format("%Y-%m-%d %H:%M")
                                );
                            }
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KnowledgeAction::Search { query } => {
            send_frame(&mut ws, &ClientFrame::SearchKnowledge { query }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeSearchResults { hits, .. } => {
                    for h in hits {
                        println!("[{}] {}", h.name, h.snippet);
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KnowledgeAction::Show { name } => {
            send_frame(&mut ws, &ClientFrame::ReadKnowledge { name }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeDocument { doc } => {
                    println!("{}", doc.content);
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KnowledgeAction::Save {
            name,
            file,
            overwrite,
        } => {
            if name.starts_with(hespa_proto::KNOWLEDGE_VAULT_PREFIX) {
                bail!("vault notes are read-only; save shared knowledge under a plain name");
            }
            let content = fs::read_to_string(&file)?;
            send_frame(
                &mut ws,
                &ClientFrame::SaveKnowledge {
                    name: name.clone(),
                    content,
                    overwrite,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeList { docs } => {
                    println!("Saved `{name}` ({} total knowledge docs).", docs.len());
                }
                ServerFrame::Error { message, .. } if message.contains("already exists") => {
                    bail!("knowledge doc `{name}` already exists; pass --overwrite to replace it")
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        KnowledgeAction::Delete { name } => {
            send_frame(
                &mut ws,
                &ClientFrame::DeleteKnowledge { name: name.clone() },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::KnowledgeList { docs } => {
                    println!("Deleted `{name}` ({} knowledge docs left).", docs.len());
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
    Ok(())
}
