use super::*;

/// Unsolicited server pushes a client opted into via `hello.features`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ClientPushes {
    pub(super) update_status: bool,
    pub(super) needs_you: bool,
    /// Channel bridges: targeted job output (`channel_delivery`).
    pub(super) channel_delivery: bool,
    /// Channel status view (`channel_statuses`).
    pub(super) channel_status: bool,
    /// `identity_links` / `chat_retargeted` pushes (channel bridges).
    pub(super) identity_links: bool,
    /// `hub_request_updated` pushes.
    pub(super) hub: bool,
    /// Peer-token connection: only events of subscribed sessions are forwarded.
    pub(super) peer: bool,
}

pub(super) fn spawn_broadcast_forwarder(
    manager: Arc<SessionManager>,
    mut bcast_rx: tokio::sync::broadcast::Receiver<DaemonBroadcast>,
    out_bcast: mpsc::Sender<ServerFrame>,
    subs_bcast: Subscriptions,
    pushes: ClientPushes,
    mut barriers: mpsc::Receiver<ServerFrame>,
) -> JoinHandle<()> {
    use tokio::sync::broadcast::error::{RecvError, TryRecvError};
    let wants_update_status = pushes.update_status;
    tokio::spawn(async move {
        // A `request_done` (barrier) goes out only after the broadcasts that were queued
        // when it arrived, i.e. after everything its request broadcast.
        let mut barrier: Option<(ServerFrame, usize)> = None;
        loop {
            let next = match barrier.take() {
                Some((frame, 0)) => {
                    if out_bcast.send(frame).await.is_err() {
                        break;
                    }
                    continue;
                }
                Some((frame, left)) => match bcast_rx.try_recv() {
                    Ok(msg) => {
                        barrier = Some((frame, left - 1));
                        Ok(msg)
                    }
                    Err(TryRecvError::Lagged(skipped)) => {
                        barrier = Some((frame, 0));
                        Err(RecvError::Lagged(skipped))
                    }
                    Err(TryRecvError::Empty) => {
                        barrier = Some((frame, 0));
                        continue;
                    }
                    Err(TryRecvError::Closed) => Err(RecvError::Closed),
                },
                None => tokio::select! {
                    biased;
                    msg = bcast_rx.recv() => msg,
                    Some(frame) = barriers.recv() => {
                        barrier = Some((frame, bcast_rx.len()));
                        continue;
                    }
                },
            };
            match next {
                Ok(other) if pushes.peer && !matches!(other, DaemonBroadcast::Event(_)) => {}
                Ok(DaemonBroadcast::HubRequestUpdated(request)) => {
                    if pushes.hub
                        && out_bcast
                            .send(ServerFrame::HubRequestUpdated { request: *request })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::Event(event)) => {
                    // Drop ephemeral deltas if the client is slow rather than blocking the daemon.
                    if event.seq == 0 {
                        if subs_bcast.read().await.contains_key(&event.session_id) {
                            let _ = out_bcast.try_send(ServerFrame::Event { event });
                        }
                        continue;
                    }
                    let fresh = match subs_bcast.write().await.get_mut(&event.session_id) {
                        Some(seqs) if !seqs.delivered(event.seq) => {
                            seqs.record(event.seq);
                            true
                        }
                        _ => false,
                    };
                    if fresh && out_bcast.send(ServerFrame::Event { event }).await.is_err() {
                        break;
                    }
                }
                Ok(DaemonBroadcast::SessionUpdated(session)) => {
                    if out_bcast
                        .send(ServerFrame::SessionUpdated { session })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::SessionDeleted { bot_id, session_id }) => {
                    if out_bcast
                        .send(ServerFrame::SessionDeleted { bot_id, session_id })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::BotCreated { bot, main_session }) => {
                    if out_bcast
                        .send(ServerFrame::BotCreated { bot, main_session })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::BotUpdated(bot, persona_sync)) => {
                    if out_bcast
                        .send(ServerFrame::BotUpdated { bot, persona_sync })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::BotDeleted(bot_id)) => {
                    if out_bcast
                        .send(ServerFrame::BotDeleted { bot_id })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::JobUpdated(job)) => {
                    if out_bcast
                        .send(ServerFrame::JobUpdated { job })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::JobDeleted(job_id)) => {
                    if out_bcast
                        .send(ServerFrame::JobDeleted { job_id })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::JobRunUpdated(run)) => {
                    if out_bcast
                        .send(ServerFrame::JobRunUpdated { run })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::PostfachAdded(item, priority)) => {
                    if out_bcast
                        .send(ServerFrame::PostfachAdded {
                            item,
                            push: true,
                            priority,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::PostfachRecorded(item)) => {
                    if out_bcast
                        .send(ServerFrame::PostfachAdded {
                            item,
                            push: false,
                            priority: hespa_proto::NotifyPriority::Default,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::ChannelStatuses(channels)) => {
                    if pushes.channel_status
                        && out_bcast
                            .send(ServerFrame::ChannelStatuses { channels })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::ChannelDelivery(delivery)) => {
                    if pushes.channel_delivery
                        && out_bcast
                            .send(ServerFrame::ChannelDelivery {
                                delivery: *delivery,
                            })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::ProposalUpdated(proposal)) => {
                    if out_bcast
                        .send(ServerFrame::ProposalUpdated { proposal })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::MemoryUpdated(fact)) => {
                    if out_bcast
                        .send(ServerFrame::MemoryUpdated { fact })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::MemoryForgotten(fact_ids)) => {
                    if out_bcast
                        .send(ServerFrame::MemoryForgotten { fact_ids })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::RoomUpdated(room)) => {
                    if out_bcast
                        .send(ServerFrame::RoomUpdated { room })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::RoomDeleted(room_id)) => {
                    if out_bcast
                        .send(ServerFrame::RoomDeleted { room_id })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::RoomMessageAdded(message)) => {
                    if out_bcast
                        .send(ServerFrame::RoomMessageAdded { message })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::GoalUpdated(session_id, goal)) => {
                    if out_bcast
                        .send(ServerFrame::GoalUpdated { session_id, goal })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::LoopUpdated(session_id, session_loop)) => {
                    if out_bcast
                        .send(ServerFrame::LoopUpdated {
                            session_id,
                            session_loop,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::KanbanTaskUpdated(task)) => {
                    if out_bcast
                        .send(ServerFrame::KanbanTaskUpdated { task: *task })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::KanbanTaskDeleted(task_id)) => {
                    if out_bcast
                        .send(ServerFrame::KanbanTaskDeleted { task_id })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::PlaybookIngestProgress(progress)) => {
                    if out_bcast
                        .send(ServerFrame::PlaybookIngestProgress { progress })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::BotSandboxes(sandboxes)) => {
                    if out_bcast
                        .send(ServerFrame::BotSandboxes { sandboxes })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::HostAuthUpdated {
                    host_id,
                    auth_token_env,
                }) => {
                    if out_bcast
                        .send(ServerFrame::HostAuthUpdated {
                            host_id,
                            auth_token_env,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::PairingCodes(codes)) => {
                    if out_bcast
                        .send(ServerFrame::PairingCodes { codes })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::IdentityLinks(groups)) => {
                    if pushes.identity_links
                        && out_bcast
                            .send(ServerFrame::IdentityLinks { groups })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::ChatRetargeted {
                    channel,
                    chat_id,
                    bot_id,
                    session_id,
                }) => {
                    if pushes.identity_links
                        && out_bcast
                            .send(ServerFrame::ChatRetargeted {
                                channel,
                                chat_id,
                                bot_id,
                                session_id,
                            })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::PairingResolved {
                    code,
                    approved,
                    channel,
                    external_id,
                    persisted,
                    persist_error,
                }) => {
                    if out_bcast
                        .send(ServerFrame::PairingResolved {
                            code,
                            approved,
                            channel,
                            external_id,
                            persisted,
                            persist_error,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::LibraryMeta(items)) => {
                    if out_bcast
                        .send(ServerFrame::LibraryMeta { items })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::JobScratch { job_id, scratch }) => {
                    if out_bcast
                        .send(ServerFrame::JobScratch { job_id, scratch })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::ReviewDraft { session_id, draft }) => {
                    if out_bcast
                        .send(ServerFrame::ReviewDraft {
                            session_id,
                            draft: *draft,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::KanbanContracts(contracts)) => {
                    if out_bcast
                        .send(ServerFrame::KanbanContracts { contracts })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::KanbanPlans(plans)) => {
                    if out_bcast
                        .send(ServerFrame::KanbanPlans { plans })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::EvolutionCandidateUpdated(candidate)) => {
                    if out_bcast
                        .send(ServerFrame::EvolutionCandidateUpdated { candidate })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::EvolutionVariantUpdated(variant)) => {
                    if out_bcast
                        .send(ServerFrame::EvolutionVariantUpdated { variant })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::EvolutionSummaryUpdated(summary)) => {
                    if out_bcast
                        .send(ServerFrame::EvolutionSummaryUpdated { summary })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::AutoConfirmUpdated { memory, evolution }) => {
                    if out_bcast
                        .send(ServerFrame::AutoConfirmSettings { memory, evolution })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::UpdateStatus(status)) => {
                    if wants_update_status
                        && out_bcast
                            .send(ServerFrame::UpdateStatus { status: *status })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
                Ok(DaemonBroadcast::NeedsYouUpdated(snapshot)) => {
                    if pushes.needs_you
                        && out_bcast
                            .send(ServerFrame::NeedsYouUpdated {
                                snapshot: *snapshot,
                            })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
                Ok(
                    DaemonBroadcast::TurnDispatched { .. } | DaemonBroadcast::DeliveryFailed { .. },
                ) => {}
                Err(RecvError::Lagged(skipped)) => {
                    // Persisted events must never be lost: refill them from the store.
                    warn!(
                        skipped,
                        "slow client lagged broadcast channel; resyncing from store"
                    );
                    if !resync_subscriptions(&manager, &out_bcast, &subs_bcast).await
                        || !resend_client_state(&manager, &out_bcast, pushes).await
                    {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
            }
        }
    })
}
