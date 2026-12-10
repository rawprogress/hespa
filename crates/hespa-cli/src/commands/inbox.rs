use super::*;

#[derive(Debug, Subcommand)]
pub enum InboxAction {
    /// List Inbox digests and pending `shared/USER.md` proposals.
    List {
        #[arg(long)]
        unread: bool,
    },
    /// Approve a pending `shared/USER.md` proposal by UUID.
    Approve { id: Uuid },
    /// Reject a pending `shared/USER.md` proposal by UUID.
    Reject { id: Uuid },
    /// Mark an Inbox digest item as read by UUID.
    Read { id: Uuid },
}

pub async fn run_inbox_command(url: &str, action: InboxAction, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        InboxAction::List { unread } => {
            send_frame(
                &mut ws,
                &ClientFrame::ListPostfach {
                    unread_only: unread,
                },
            )
            .await?;
            let items = match recv_frame(&mut ws).await? {
                ServerFrame::Postfach { items } => items,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };

            send_frame(&mut ws, &ClientFrame::ListProposals).await?;
            let pending: Vec<_> = match recv_frame(&mut ws).await? {
                ServerFrame::Proposals { proposals } => proposals
                    .into_iter()
                    .filter(|p| p.status == hespa_proto::ProposalStatus::Pending)
                    .collect(),
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };

            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "items": items,
                        "pending_proposals": pending,
                    }))?
                );
                return Ok(());
            }

            println!("Inbox ({}):", items.len());
            for item in items {
                let mark = if item.read { " " } else { "●" };
                println!(
                    "{mark} {} [{}] {} — {}",
                    item.id,
                    item.created_at.format("%Y-%m-%d %H:%M"),
                    item.title,
                    item.summary
                );
            }

            println!("\nPending USER.md proposals ({}):", pending.len());
            for p in pending {
                println!("◆ {} — {} ({})", p.id, p.proposed_text, p.reason);
            }
        }
        InboxAction::Approve { id } => {
            send_frame(
                &mut ws,
                &ClientFrame::ResolveProposal {
                    proposal_id: id,
                    approve: true,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::ProposalUpdated { proposal } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&proposal)?);
                    } else {
                        println!(
                            "Approved proposal {} ({}).",
                            proposal.id,
                            proposal.status.as_str()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        InboxAction::Reject { id } => {
            send_frame(
                &mut ws,
                &ClientFrame::ResolveProposal {
                    proposal_id: id,
                    approve: false,
                },
            )
            .await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::ProposalUpdated { proposal } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&proposal)?);
                    } else {
                        println!(
                            "Rejected proposal {} ({}).",
                            proposal.id,
                            proposal.status.as_str()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        InboxAction::Read { id } => {
            send_frame(&mut ws, &ClientFrame::MarkPostfachRead { item_id: id }).await?;
            send_frame(&mut ws, &ClientFrame::Ping).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Pong | ServerFrame::Postfach { .. } => {
                        println!("Marked Inbox item {id} as read.");
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
