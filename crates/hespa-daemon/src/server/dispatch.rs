use super::*;

pub(super) async fn dispatch_frame(
    frame: ClientFrame,
    manager: &Arc<SessionManager>,
    subscriptions: &Subscriptions,
    remote_proxies: &RemoteProxies,
    out_tx: &ReplyTx,
    peer: Option<&PeerGrant>,
    paged_history: bool,
) {
    let result: Result<Option<ServerFrame>, String> = match frame {
        ClientFrame::Hello { .. } => Ok(None),
        // `handle_socket` unwraps a request before dispatching it.
        ClientFrame::Request { .. } => Err("requests do not nest".to_owned()),
        ClientFrame::Ping => Ok(Some(ServerFrame::Pong)),
        ClientFrame::ListBots => bots_frame(manager).map(Some),
        // Mutations below broadcast their canonical ServerFrame via `SessionManager`
        // to every connected client (including the requester) without duplicate frames.
        ClientFrame::CreateBot { spec } => manager
            .create_bot(&spec)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::UpdateBot { bot_id, spec } => manager
            .update_bot(bot_id, &spec)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::DeleteBot { bot_id } => manager
            .delete_bot(bot_id)
            .await
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListEndpointModels {
            base_url,
            api_key,
            api_key_env,
            bot_id,
            refresh,
        } => manager
            .list_endpoint_models(base_url, api_key, api_key_env, bot_id, refresh)
            .await
            .map(Some)
            .map_err(|e| e.to_string()),
        ClientFrame::SetBotApiKey { bot_id, api_key } => manager
            .set_bot_api_key(bot_id, &api_key)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListSessions { bot_id } => sessions_frame(manager, bot_id).map(Some),
        ClientFrame::CreateThread {
            bot_id,
            title,
            worktree,
            id: Some(id),
            untrusted,
        } => {
            if worktree {
                Err("`id` is not supported together with `worktree`".to_owned())
            } else {
                manager
                    .create_thread_with_client_id(id, bot_id, &title, untrusted)
                    .await
                    .map(|_| None)
                    .map_err(|e| e.to_string())
            }
        }
        ClientFrame::CreateThread {
            bot_id,
            title,
            worktree,
            id: None,
            untrusted,
        } => manager
            .create_thread_with_worktree(
                bot_id,
                &title,
                worktree,
                untrusted.then_some(crate::manager::TaintSource::Channel),
            )
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ForkSession {
            session_id,
            title,
            at_seq,
        } => manager
            .fork_session(session_id, &title, at_seq)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::GetReviewDraft { session_id } => manager
            .review_draft(session_id)
            .map(|draft| Some(ServerFrame::ReviewDraft { session_id, draft }))
            .map_err(|e| e.to_string()),
        ClientFrame::SaveReviewDraft { session_id, draft } => manager
            .save_review_draft(session_id, &draft)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::RenameSession { session_id, title } => manager
            .rename_session(session_id, &title)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::PinSession { session_id, pinned } => manager
            .pin_session(session_id, pinned)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ArchiveSession {
            session_id,
            archived,
        } => manager
            .archive_session(session_id, archived)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::DeleteSession { session_id } => manager
            .delete_session(session_id)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::Subscribe {
            session_id,
            after_seq,
            tail,
        } => {
            subscriptions
                .write()
                .await
                .insert(session_id, DeliveredSeqs::new(after_seq));
            // Clients without the feature always get the full replay.
            let replayed = match tail.filter(|_| paged_history) {
                Some(tail) => {
                    manager
                        .replay_tail(session_id, after_seq, tail)
                        .await
                        .map(|(w, perms)| {
                            let window = hespa_proto::ReplayWindow {
                                start_seq: w.start_seq,
                                has_older: w.has_older,
                                reset: w.reset,
                                context: w.context,
                            };
                            (w.events, perms, Some(window))
                        })
                }
                None => manager
                    .replay(session_id, after_seq)
                    .await
                    .map(|(events, perms)| (events, perms, None)),
            };
            match replayed {
                Ok((events, pending_permissions, window)) => {
                    if let Some(last_seq) = events.iter().map(|e| e.seq).max()
                        && let Some(seqs) = subscriptions.write().await.get_mut(&session_id)
                    {
                        seqs.advance_base(last_seq);
                    }
                    let _ = out_tx
                        .send(ServerFrame::Replay {
                            session_id,
                            events,
                            pending_permissions,
                            window,
                        })
                        .await;
                    // Background tasks are ephemeral (never replayed): follow the replay
                    // with the engine's current snapshot so running tasks survive reloads.
                    let _ = out_tx
                        .untagged()
                        .send(ServerFrame::Event {
                            event: hespa_proto::SessionEvent {
                                seq: 0,
                                session_id,
                                ts: Utc::now(),
                                payload: manager.background_tasks_snapshot(session_id).await,
                            },
                        })
                        .await;
                    Ok(None)
                }
                Err(e) => Err(e.to_string()),
            }
        }
        ClientFrame::LoadOlderEvents {
            session_id,
            before_seq,
            limit,
            down_to_seq,
        } => manager
            .older_events(session_id, before_seq, limit, down_to_seq)
            .map(|(events, has_older)| {
                Some(ServerFrame::OlderEvents {
                    session_id,
                    before_seq,
                    events,
                    has_older,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::LoadNewerEvents {
            session_id,
            after_seq,
            limit,
        } => manager
            .newer_events(session_id, after_seq, limit)
            .map(|(events, has_newer)| {
                Some(ServerFrame::NewerEvents {
                    session_id,
                    after_seq,
                    events,
                    has_newer,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::LoadEventsAround {
            session_id,
            seq,
            radius,
        } => manager
            .events_around(session_id, seq, radius)
            .map(|w| {
                Some(ServerFrame::EventsAround {
                    session_id,
                    seq,
                    events: w.events,
                    start_seq: w.start_seq,
                    has_older: w.has_older,
                    has_newer: w.has_newer,
                    context: w.context,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::Unsubscribe { session_id } => {
            subscriptions.write().await.remove(&session_id);
            let mut proxies = remote_proxies.write().await;
            let stale_keys: Vec<(String, Uuid)> = proxies
                .keys()
                .filter(|(_, sid)| *sid == session_id)
                .cloned()
                .collect();
            for key in stale_keys {
                if let Some(proxy) = proxies.remove(&key) {
                    proxy.relay_task.abort();
                }
            }
            Ok(None)
        }
        ClientFrame::SendMessage {
            session_id,
            delivery_id,
            text,
            mode,
            attachments,
            untrusted,
            origin,
        } => {
            // Bridges name their chat; every other client is local (TUI, Web, CLI, editor).
            let origin = origin.unwrap_or(hespa_proto::MessageOrigin::Local);
            if untrusted {
                manager
                    .send_untrusted_message(session_id, delivery_id, text, attachments, origin)
                    .await
            } else {
                manager
                    .send_user_message_v5(
                        session_id,
                        delivery_id,
                        text,
                        mode,
                        attachments,
                        Some(origin),
                    )
                    .await
            }
        }
        .map(|()| None)
        .map_err(|e| e.to_string()),
        ClientFrame::Interrupt { session_id } => manager
            .interrupt(session_id)
            .await
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ClearSession { session_id } => manager
            .clear_session(session_id)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::RespondPermission {
            session_id,
            request_id,
            behavior,
        } => manager
            .respond_permission(session_id, &request_id, behavior)
            .await
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::AnswerQuestion {
            session_id,
            request_id,
            answers,
        } => manager
            .answer_question(session_id, &request_id, answers)
            .await
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::SearchHistory {
            query,
            bot_id,
            limit,
        } => manager
            .search_history(&query, bot_id, limit)
            .map(|hits| Some(ServerFrame::SearchResults { query, hits }))
            .map_err(|e| e.to_string()),
        ClientFrame::MarkRead { session_id } => manager
            .mark_read(session_id)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        // Proactivity & Postfach
        ClientFrame::ListJobs { bot_id } => manager
            .list_jobs(bot_id)
            .map(|jobs| Some(ServerFrame::Jobs { jobs }))
            .map_err(|e| e.to_string()),
        ClientFrame::CreateJob { spec } => manager
            .create_job(&spec)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::UpdateJob { job_id, spec } => manager
            .update_job(job_id, &spec)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::RunJobNow { job_id } => manager
            .run_job_now(job_id)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListJobRuns { job_id, limit } => manager
            .list_job_runs(job_id, usize::try_from(limit).unwrap_or(30))
            .map(|runs| Some(ServerFrame::JobRuns { job_id, runs }))
            .map_err(|e| e.to_string()),
        ClientFrame::DeleteJob { job_id } => manager
            .delete_job(job_id)
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ToggleJob { job_id, enabled } => manager
            .toggle_job(job_id, enabled)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListPostfach { unread_only } => manager
            .list_postfach(unread_only)
            .map(|items| Some(ServerFrame::Postfach { items }))
            .map_err(|e| e.to_string()),
        ClientFrame::MarkPostfachRead { item_id } => manager
            .mark_postfach_read(item_id)
            .and_then(|_| manager.list_postfach(false))
            .map(|items| Some(ServerFrame::Postfach { items }))
            .map_err(|e| e.to_string()),
        // Shared User Core Proposals & Knowledge Base
        ClientFrame::ListProposals => manager
            .list_proposals()
            .map(|proposals| Some(ServerFrame::Proposals { proposals }))
            .map_err(|e| e.to_string()),
        ClientFrame::ResolveProposal {
            proposal_id,
            approve,
        } => manager
            .resolve_proposal(proposal_id, approve)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListKnowledge => manager
            .list_knowledge()
            .map(|docs| Some(ServerFrame::KnowledgeList { docs }))
            .map_err(|e| e.to_string()),
        ClientFrame::SearchKnowledge { query } => manager
            .search_knowledge(&query)
            .map(|hits| Some(ServerFrame::KnowledgeSearchResults { query, hits }))
            .map_err(|e| e.to_string()),
        ClientFrame::ReadKnowledge { name } => manager
            .read_knowledge(&name)
            .map(|doc| Some(ServerFrame::KnowledgeDocument { doc }))
            .map_err(|e| e.to_string()),
        ClientFrame::SaveKnowledge {
            name,
            content,
            overwrite,
        } => manager
            .save_knowledge(&name, &content, overwrite)
            .and_then(|_| manager.list_knowledge())
            .map(|docs| Some(ServerFrame::KnowledgeList { docs }))
            .map_err(|e| e.to_string()),
        ClientFrame::DeleteKnowledge { name } => manager
            .delete_knowledge(&name)
            .and_then(|_| manager.list_knowledge())
            .map(|docs| Some(ServerFrame::KnowledgeList { docs }))
            .map_err(|e| e.to_string()),
        // Bi-Temporal ACT-R Cognitive Memory
        ClientFrame::ListMemory {
            bot_id,
            include_invalidated,
            limit,
        } => manager
            .list_memory(bot_id, include_invalidated, limit)
            .map(|(facts, stats)| Some(ServerFrame::MemoryList { facts, stats }))
            .map_err(|e| e.to_string()),
        ClientFrame::RecallMemory {
            query,
            bot_id,
            as_of,
            limit,
        } => manager
            .recall_memory_hybrid(&query, bot_id, as_of, limit)
            .await
            .map(|hits| Some(ServerFrame::MemoryRecalled { query, hits }))
            .map_err(|e| e.to_string()),
        ClientFrame::RememberMemory { spec } => manager
            .remember_memory(&spec)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ConfirmMemory { fact_id } => manager
            .confirm_memory(fact_id)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::InvalidateMemory { fact_id, reason } => manager
            .invalidate_memory(fact_id, reason.as_deref())
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::MemoryHistory { subject, predicate } => manager
            .memory_history(&subject, predicate.as_deref())
            .map(|facts| Some(ServerFrame::MemoryHistoryResult { subject, facts }))
            .map_err(|e| e.to_string()),
        ClientFrame::ExportMemory {
            bot_id,
            include_invalidated,
            format,
        } => manager
            .export_memory(bot_id, include_invalidated, format)
            .map(|export| Some(ServerFrame::MemoryExported { export }))
            .map_err(|e| e.to_string()),
        ClientFrame::ForgetMemory { fact_id, confirm } => manager
            .forget_memory_hard(fact_id, confirm)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ReviewMemory { bot_id } => manager
            .review_memory(bot_id)
            .map(|report| Some(ServerFrame::MemoryReview { report }))
            .map_err(|e| e.to_string()),
        ClientFrame::CompactMemory => manager
            .compact_memory()
            .map(|report| Some(ServerFrame::MemoryCompacted { report }))
            .map_err(|e| e.to_string()),
        // War-Rooms
        ClientFrame::ListRooms => manager
            .list_rooms()
            .map(|rooms| Some(ServerFrame::Rooms { rooms }))
            .map_err(|e| e.to_string()),
        ClientFrame::CreateRoom { name, bot_ids } => manager
            .create_room(&name, bot_ids)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::DeleteRoom { room_id } => manager
            .delete_room(room_id)
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListRoomMessages { room_id } => manager
            .list_room_messages(room_id)
            .map(|messages| Some(ServerFrame::RoomMessages { room_id, messages }))
            .map_err(|e| e.to_string()),
        ClientFrame::SendRoomMessage { room_id, text } => manager
            .send_room_message(room_id, text)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        // Git Worktree Actions & Turn Checkpoints (`/rewind`)
        ClientFrame::WorktreeAction { session_id, action } => manager
            .worktree_action(session_id, action)
            .await
            .map(|output| {
                Some(ServerFrame::WorktreeActionResult {
                    session_id,
                    action,
                    output,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::ListCheckpoints { session_id } => manager
            .list_checkpoints(session_id)
            .map(|checkpoints| {
                Some(ServerFrame::Checkpoints {
                    session_id,
                    checkpoints,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::RewindCheckpoint {
            session_id,
            checkpoint_id,
        } => manager
            .rewind_checkpoint(session_id, checkpoint_id)
            .await
            .map(|(message, undo_ref)| {
                Some(ServerFrame::RewindResult {
                    session_id,
                    checkpoint_id,
                    message,
                    undo_ref: Some(undo_ref),
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::PreviewRewind {
            session_id,
            checkpoint_id,
        } => manager
            .preview_rewind(session_id, checkpoint_id)
            .await
            .map(|(workspace, files)| {
                Some(ServerFrame::RewindPreview {
                    session_id,
                    checkpoint_id,
                    workspace,
                    files,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::UndoRewind {
            session_id,
            backup_ref,
        } => manager
            .undo_rewind(session_id, backup_ref.as_deref())
            .await
            .map(|message| {
                Some(ServerFrame::RewindUndone {
                    session_id,
                    message,
                })
            })
            .map_err(|e| e.to_string()),
        // Live Audit Trail
        ClientFrame::ListAudit {
            bot_id,
            kind,
            limit,
        } => manager
            .list_audit(bot_id, kind.as_deref(), limit)
            .map(|entries| Some(ServerFrame::AuditLog { entries }))
            .map_err(|e| e.to_string()),
        // Skill & MCP Library
        ClientFrame::ListLibrary => manager
            .list_library()
            .map(|items| Some(ServerFrame::Library { items }))
            .map_err(|e| e.to_string()),
        ClientFrame::ListCatalog => manager
            .catalog_snapshot()
            .map(|(entries, gallery)| Some(ServerFrame::Catalog { entries, gallery }))
            .map_err(|e| e.to_string()),
        ClientFrame::AddCatalogRecipe { recipe_id } => manager
            .add_catalog_recipe(&recipe_id)
            .and_then(|()| manager.catalog_snapshot())
            .map(|(entries, gallery)| Some(ServerFrame::Catalog { entries, gallery }))
            .map_err(|e| e.to_string()),
        ClientFrame::CreateLibraryItem { spec } => manager
            .create_library_item(&spec)
            .and_then(|_| manager.list_library())
            .map(|items| Some(ServerFrame::Library { items }))
            .map_err(|e| e.to_string()),
        ClientFrame::DeleteLibraryItem { item_id } => manager
            .delete_library_item(item_id)
            .and_then(|()| manager.list_library())
            .map(|items| Some(ServerFrame::Library { items }))
            .map_err(|e| e.to_string()),
        ClientFrame::AssignLibraryItem {
            bot_id,
            item_id,
            assigned,
        } => manager
            .assign_library_item(bot_id, item_id, assigned)
            .map(|item_ids| Some(ServerFrame::BotLibrary { bot_id, item_ids }))
            .map_err(|e| e.to_string()),
        ClientFrame::ListBotLibrary { bot_id } => manager
            .list_bot_library(bot_id)
            .map(|item_ids| Some(ServerFrame::BotLibrary { bot_id, item_ids }))
            .map_err(|e| e.to_string()),
        // Multi-Host Registry, Live Mesh Federation & Quota Analytics
        ClientFrame::ListHosts => manager
            .list_hosts()
            .map(|hosts| Some(ServerFrame::Hosts { hosts }))
            .map_err(|e| e.to_string()),
        ClientFrame::AddHost {
            name,
            ws_url,
            tailscale_name,
        } => manager
            .add_host(&name, &ws_url, tailscale_name.as_deref())
            .and_then(|_| manager.list_hosts())
            .map(|hosts| Some(ServerFrame::Hosts { hosts }))
            .map_err(|e| e.to_string()),
        ClientFrame::RemoveHost { host_id } => manager
            .remove_host(host_id)
            .and_then(|()| manager.list_hosts())
            .map(|hosts| Some(ServerFrame::Hosts { hosts }))
            .map_err(|e| e.to_string()),
        ClientFrame::ListRemoteBots => manager
            .list_remote_bots()
            .await
            .map(|hosts| Some(ServerFrame::RemoteBots { hosts }))
            .map_err(|e| e.to_string()),
        ClientFrame::SendRemoteMessage {
            host_name,
            bot_name,
            text,
        } => manager
            .send_remote_message(&host_name, &bot_name, &text)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::RemoteListSessions { host_name, bot_id } => manager
            .list_remote_sessions(&host_name, bot_id)
            .await
            .map(|sessions| {
                Some(ServerFrame::RemoteSessions {
                    host_name,
                    bot_id,
                    sessions,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::RemoteSubscribe {
            host_name,
            session_id,
            after_seq,
            tail,
        } => match manager
            .open_remote_stream(
                &host_name,
                session_id,
                after_seq,
                tail.filter(|_| paged_history),
            )
            .await
        {
            Ok((cmd_tx, mut evt_rx)) => {
                let host_key = host_name.to_ascii_lowercase();
                let proxy_id = NEXT_PROXY_ID.fetch_add(1, Ordering::Relaxed);
                let out_relay = out_tx.untagged();
                let host_for_relay = host_name.clone();
                let proxies_cleanup = Arc::clone(remote_proxies);
                let key_for_cleanup = (host_key.clone(), session_id);
                let relay_task = tokio::spawn(async move {
                    while let Some(frame) = evt_rx.recv().await {
                        match frame {
                            ServerFrame::Replay {
                                session_id,
                                events,
                                pending_permissions,
                                window,
                            } => {
                                if out_relay
                                    .send(ServerFrame::RemoteReplay {
                                        host_name: host_for_relay.clone(),
                                        session_id,
                                        events,
                                        pending_permissions,
                                        window,
                                    })
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            ServerFrame::OlderEvents {
                                session_id,
                                before_seq,
                                events,
                                has_older,
                            } => {
                                if out_relay
                                    .send(ServerFrame::RemoteOlderEvents {
                                        host_name: host_for_relay.clone(),
                                        session_id,
                                        before_seq,
                                        events,
                                        has_older,
                                    })
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            ServerFrame::Event { event } => {
                                let is_ephemeral = event.seq == 0;
                                let wrapped = ServerFrame::RemoteEvent {
                                    host_name: host_for_relay.clone(),
                                    event,
                                };
                                if is_ephemeral {
                                    let _ = out_relay.try_send(wrapped);
                                } else if out_relay.send(wrapped).await.is_err() {
                                    break;
                                }
                            }
                            ServerFrame::Error { code, message } => {
                                if out_relay
                                    .send(ServerFrame::Error { code, message })
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    let mut proxies = proxies_cleanup.write().await;
                    if proxies
                        .get(&key_for_cleanup)
                        .is_some_and(|p| p.proxy_id == proxy_id)
                    {
                        proxies.remove(&key_for_cleanup);
                    }
                });

                let mut proxies = remote_proxies.write().await;
                if let Some(prev) = proxies.insert(
                    (host_key, session_id),
                    RemoteProxyHandle {
                        proxy_id,
                        cmd_tx,
                        relay_task,
                    },
                ) {
                    prev.relay_task.abort();
                }
                Ok(None)
            }
            Err(e) => Err(e.to_string()),
        },
        ClientFrame::RemoteSendMessage {
            host_name,
            session_id,
            delivery_id,
            text,
        } => {
            let remote_frame = ClientFrame::SendMessage {
                session_id,
                delivery_id,
                text,
                mode: InboxMode::Queue,
                attachments: Vec::new(),
                untrusted: false,
                origin: None,
            };
            forward_or_send_remote(
                manager,
                remote_proxies,
                &host_name,
                session_id,
                remote_frame,
            )
            .await
            .map(|()| None)
        }
        ClientFrame::RemoteInterrupt {
            host_name,
            session_id,
        } => {
            let remote_frame = ClientFrame::Interrupt { session_id };
            forward_or_send_remote(
                manager,
                remote_proxies,
                &host_name,
                session_id,
                remote_frame,
            )
            .await
            .map(|()| None)
        }
        ClientFrame::RemoteRespondPermission {
            host_name,
            session_id,
            request_id,
            behavior,
        } => {
            let remote_frame = ClientFrame::RespondPermission {
                session_id,
                request_id,
                behavior,
            };
            forward_or_send_remote(
                manager,
                remote_proxies,
                &host_name,
                session_id,
                remote_frame,
            )
            .await
            .map(|()| None)
        }
        ClientFrame::RemoteAnswerQuestion {
            host_name,
            session_id,
            request_id,
            answers,
        } => {
            let remote_frame = ClientFrame::AnswerQuestion {
                session_id,
                request_id,
                answers,
            };
            forward_or_send_remote(
                manager,
                remote_proxies,
                &host_name,
                session_id,
                remote_frame,
            )
            .await
            .map(|()| None)
        }
        ClientFrame::RemoteLoadOlderEvents {
            host_name,
            session_id,
            before_seq,
            limit,
            down_to_seq,
        } => {
            // The page comes back over the open stream, so it needs one.
            let key = (host_name.to_ascii_lowercase(), session_id);
            let cmd_tx = remote_proxies
                .read()
                .await
                .get(&key)
                .map(|p| p.cmd_tx.clone());
            match cmd_tx {
                Some(tx) => tx
                    .send(ClientFrame::LoadOlderEvents {
                        session_id,
                        before_seq,
                        limit,
                        down_to_seq,
                    })
                    .await
                    .map(|()| None)
                    .map_err(|_| format!("remote session stream to `{host_name}` is closed")),
                None => Err(format!("remote session is not subscribed on `{host_name}`")),
            }
        }
        ClientFrame::GetQuotaStats => manager
            .quota_stats()
            .await
            .map(|stats| Some(ServerFrame::QuotaStats { stats }))
            .map_err(|e| e.to_string()),
        ClientFrame::RefreshEngineQuotas => {
            // Engine reads take seconds: answer in the background so later frames on this
            // connection are not held up.
            let manager = Arc::clone(manager);
            let out_tx = out_tx.deferred();
            tokio::spawn(async move {
                manager.refresh_engine_quotas().await;
                let frame = match manager.quota_stats().await {
                    Ok(stats) => ServerFrame::QuotaStats { stats },
                    Err(err) => ServerFrame::Error {
                        code: "quota_refresh_failed".to_owned(),
                        message: err.to_string(),
                    },
                };
                let _ = out_tx.send(frame).await;
            });
            Ok(None)
        }
        // Goals (`/goal`) & Session Loops (`/loop`)
        ClientFrame::SetGoal {
            session_id,
            objective,
            contract,
            subgoals,
            quality_gates,
            max_turns,
        } => manager
            .set_goal(
                session_id,
                objective,
                contract,
                subgoals,
                quality_gates,
                max_turns,
            )
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::GoalAction { session_id, action } => {
            let is_read_only = matches!(action, GoalActionKind::Status);
            manager
                .goal_action(session_id, action)
                .await
                .map(|goal| {
                    if is_read_only {
                        Some(ServerFrame::GoalUpdated { session_id, goal })
                    } else {
                        None
                    }
                })
                .map_err(|e| e.to_string())
        }
        ClientFrame::SetLoop {
            session_id,
            prompt,
            interval_secs,
            max_ticks,
        } => manager
            .set_loop(session_id, prompt, interval_secs, max_ticks)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::LoopAction { session_id, action } => {
            let is_read_only = action == LoopActionKind::Status;
            manager
                .loop_action(session_id, action)
                .map(|session_loop| {
                    if is_read_only {
                        Some(ServerFrame::LoopUpdated {
                            session_id,
                            session_loop,
                        })
                    } else {
                        None
                    }
                })
                .map_err(|e| e.to_string())
        }
        // Multi-Agent Kanban Board
        ClientFrame::ListKanban { board } => {
            let board_label = board
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_KANBAN_BOARD)
                .to_owned();
            manager
                .list_kanban(board.as_deref())
                .map(|tasks| {
                    Some(ServerFrame::KanbanBoard {
                        board: board_label,
                        tasks,
                    })
                })
                .map_err(|e| e.to_string())
        }
        ClientFrame::GetKanbanTask { task_id } => manager
            .get_kanban_task_detail(task_id)
            .map(|(task, comments)| Some(ServerFrame::KanbanTaskDetail { task, comments }))
            .map_err(|e| e.to_string()),
        ClientFrame::CreateKanbanTask {
            board,
            title,
            body,
            assignee_bot_id,
            reviewer_bot_id,
            workspace_mode,
            parent_ids,
            goal_mode,
            quality_gate_cmd,
        } => manager
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board,
                title,
                body,
                assignee_bot_id,
                reviewer_bot_id,
                workspace_mode,
                parent_ids,
                goal_mode,
                quality_gate_cmd,
                quality_gate_from_agent: false,
            })
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::UpdateKanbanTask {
            task_id,
            status,
            assignee_bot_id,
            reviewer_bot_id,
            title,
            body,
            comment,
        } => {
            if status == Some(hespa_proto::KanbanStatus::Done)
                && let Err(msg) = manager.verify_kanban_done_contract(task_id).await
            {
                Err(msg)
            } else {
                manager
                    .operator_update_kanban_task(
                        task_id,
                        &crate::db::UpdateKanbanPatch {
                            status,
                            assignee_bot_id,
                            reviewer_bot_id,
                            title,
                            body,
                            comment,
                        },
                    )
                    .await
                    .map(|_| None)
                    .map_err(|e| e.to_string())
            }
        }
        ClientFrame::AddKanbanComment {
            task_id,
            author,
            body,
        } => manager
            .add_kanban_comment(task_id, &author, &body)
            .and_then(|_| manager.get_kanban_task_detail(task_id))
            .map(|(task, comments)| Some(ServerFrame::KanbanTaskDetail { task, comments }))
            .map_err(|e| e.to_string()),
        ClientFrame::ReplyKanbanTask {
            task_id,
            message,
            resume,
        } => manager
            .reply_kanban_task(task_id, &message, resume)
            .await
            .map(|(task, comments)| Some(ServerFrame::KanbanTaskDetail { task, comments }))
            .map_err(|e| e.to_string()),
        ClientFrame::KanbanReviewVerdict {
            task_id,
            verdict,
            findings,
            summary,
        } => manager
            .kanban_review_verdict(
                task_id,
                verdict,
                &findings,
                summary.as_deref(),
                "operator",
                crate::ship::VerdictActor::Operator,
            )
            .await
            .and_then(|_| manager.get_kanban_task_detail(task_id))
            .map(|(task, comments)| Some(ServerFrame::KanbanTaskDetail { task, comments }))
            .map_err(|e| e.to_string()),
        ClientFrame::ShipKanbanTask { task_id } => manager
            .ship_kanban_task_now(task_id)
            .await
            .and_then(|_| manager.get_kanban_task_detail(task_id))
            .map(|(task, comments)| Some(ServerFrame::KanbanTaskDetail { task, comments }))
            .map_err(|e| e.to_string()),
        ClientFrame::RecheckKanbanCi { task_id } => manager
            .recheck_kanban_ci(task_id)
            .await
            .and_then(|_| manager.get_kanban_task_detail(task_id))
            .map(|(task, comments)| Some(ServerFrame::KanbanTaskDetail { task, comments }))
            .map_err(|e| e.to_string()),
        ClientFrame::MergeKanbanTask { task_id } => manager
            .enqueue_kanban_merge(task_id)
            .await
            .and_then(|_| manager.get_kanban_task_detail(task_id))
            .map(|(task, comments)| Some(ServerFrame::KanbanTaskDetail { task, comments }))
            .map_err(|e| e.to_string()),
        ClientFrame::GetKanbanBoardSettings { board } => manager
            .get_kanban_board_settings(&board)
            .map(|settings| Some(ServerFrame::KanbanBoardSettings { settings }))
            .map_err(|e| e.to_string()),
        ClientFrame::SetKanbanBoardSettings { settings } => manager
            .set_kanban_board_settings(&settings)
            .map(|settings| Some(ServerFrame::KanbanBoardSettings { settings }))
            .map_err(|e| e.to_string()),
        ClientFrame::GetEpicReport { board } => manager
            .epic_report(board.as_deref())
            .map(|report| Some(ServerFrame::EpicReport { report }))
            .map_err(|e| e.to_string()),
        ClientFrame::ListKanbanPlans => manager
            .list_kanban_plans()
            .map(|plans| Some(ServerFrame::KanbanPlans { plans }))
            .map_err(|e| e.to_string()),
        ClientFrame::ApproveKanbanPlan { board } => {
            match manager.approve_kanban_plan(&board).await {
                Ok(_) => manager
                    .list_kanban_plans()
                    .map(|plans| Some(ServerFrame::KanbanPlans { plans }))
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            }
        }
        ClientFrame::RejectKanbanPlan { board, feedback } => {
            match manager
                .reject_kanban_plan(&board, feedback.as_deref())
                .await
            {
                Ok(_) => manager
                    .list_kanban_plans()
                    .map(|plans| Some(ServerFrame::KanbanPlans { plans }))
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            }
        }
        ClientFrame::DeleteKanbanTask { task_id } => manager
            .operator_delete_kanban_task(task_id)
            .await
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::DispatchKanban { board } => {
            let board_label = board
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_KANBAN_BOARD)
                .to_owned();
            match manager.dispatch_kanban(board.as_deref()).await {
                Ok(_) => manager
                    .list_kanban(board.as_deref())
                    .map(|tasks| {
                        Some(ServerFrame::KanbanBoard {
                            board: board_label,
                            tasks,
                        })
                    })
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            }
        }
        // Power-User Session Commands & `@`-ContextRef
        ClientFrame::AskBtw {
            session_id,
            question,
        } => match manager.ask_btw(session_id, &question).await {
            Ok(answer) => Ok(Some(ServerFrame::BtwReply {
                session_id,
                question,
                answer,
                error: None,
            })),
            Err(err) => Ok(Some(ServerFrame::BtwReply {
                session_id,
                question,
                answer: String::new(),
                error: Some(err.to_string()),
            })),
        },
        ClientFrame::RunBackground {
            bot_id,
            prompt,
            title,
        } => manager
            .run_background(bot_id, prompt, title)
            .await
            .map(|session| Some(ServerFrame::BackgroundStarted { session }))
            .map_err(|e| e.to_string()),
        ClientFrame::HandoffSession {
            session_id,
            target,
            chat_id,
        } => match manager
            .handoff_session(session_id, target, chat_id.as_deref())
            .await
        {
            Ok(detail) => Ok(Some(ServerFrame::HandoffResult {
                session_id,
                target,
                ok: true,
                detail,
            })),
            Err(err) => Ok(Some(ServerFrame::HandoffResult {
                session_id,
                target,
                ok: false,
                detail: err.to_string(),
            })),
        },
        ClientFrame::ExportSession {
            session_id,
            format,
            redact_secrets,
        } => manager
            .export_session(session_id, format, redact_secrets)
            .map(|(filename, content, redacted_count)| {
                Some(ServerFrame::SessionExported {
                    session_id,
                    format,
                    filename,
                    content,
                    redacted_count,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::CompleteContextRef { session_id, prefix } => manager
            .complete_context_ref(session_id, &prefix)
            .await
            .map(|items| Some(ServerFrame::ContextRefCompletions { prefix, items }))
            .map_err(|e| e.to_string()),
        // Event-Hooks & Outbound Webhooks
        ClientFrame::ListConfigIssues => {
            if let Some(path) = manager.config_path() {
                crate::config_validate::check_and_record_config(path);
            }
            Ok(Some(ServerFrame::ConfigIssues {
                issues: crate::config_validate::current_issues(),
            }))
        }
        ClientFrame::GetMaintenanceStatus => manager
            .maintenance_status(None)
            .await
            .map(|status| Some(ServerFrame::MaintenanceStatus { status }))
            .map_err(|e| e.to_string()),
        ClientFrame::RunMaintenance { dry_run, vacuum } => {
            // A run takes seconds: answer in the background so later frames on this
            // connection are not held up.
            let manager = Arc::clone(manager);
            let out_tx = out_tx.deferred();
            tokio::spawn(async move {
                let opts = crate::maintenance::RunOptions {
                    trigger: hespa_proto::MaintenanceTrigger::Manual,
                    dry_run,
                    full_vacuum: vacuum,
                };
                let frame = match manager.run_maintenance(opts).await {
                    Ok(report) => match manager.maintenance_status(Some(report)).await {
                        Ok(status) => ServerFrame::MaintenanceStatus { status },
                        Err(err) => ServerFrame::Error {
                            code: "maintenance_failed".to_owned(),
                            message: err.to_string(),
                        },
                    },
                    Err(err) => ServerFrame::Error {
                        code: "maintenance_failed".to_owned(),
                        message: err.to_string(),
                    },
                };
                let _ = out_tx.send(frame).await;
            });
            Ok(None)
        }
        ClientFrame::ListHooks => manager
            .list_hooks()
            .map(|hooks| Some(ServerFrame::HooksList { hooks }))
            .map_err(|e| e.to_string()),
        ClientFrame::UpsertHook { hook } => manager
            .upsert_hook(&hook)
            .await
            .and_then(|_| manager.list_hooks())
            .map(|hooks| Some(ServerFrame::HooksList { hooks }))
            .map_err(|e| e.to_string()),
        ClientFrame::DeleteHook { id } => manager
            .delete_hook(&id)
            .await
            .and_then(|()| manager.list_hooks())
            .map(|hooks| Some(ServerFrame::HooksList { hooks }))
            .map_err(|e| e.to_string()),
        ClientFrame::TestHook { id } => manager
            .test_hook(&id)
            .await
            .map(|(ok, detail)| Some(ServerFrame::HookTested { id, ok, detail }))
            .map_err(|e| e.to_string()),
        // Autonomous Coding: File-by-File Code Review, Inline Comments, PR & Epic DAG Planner
        ClientFrame::WorktreeDiffFiles { session_id } => manager
            .worktree_diff_files(session_id)
            .await
            .map(|(branch, base_branch, files, pr_url)| {
                Some(ServerFrame::WorktreeDiffFiles {
                    session_id,
                    branch,
                    base_branch,
                    files,
                    pr_url,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::SubmitReviewComments {
            session_id,
            task_id,
            comments,
            summary,
        } => manager
            .submit_review_comments(session_id, task_id, &comments, &summary)
            .await
            .map(|()| None)
            .map_err(|e| e.to_string()),
        ClientFrame::OpenWorktreePr {
            session_id,
            task_id,
            title,
            body,
        } => manager
            .open_worktree_pr(session_id, task_id, title.as_deref(), body.as_deref())
            .await
            .map(|(pr_url, output)| {
                Some(ServerFrame::WorktreePrOpened {
                    session_id,
                    task_id,
                    pr_url,
                    output,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::PlanEpic {
            bot_id,
            coder_bot_id,
            reviewer_bot_id,
            board,
            spec,
            ship,
            auto_merge,
            auto_approve,
        } => {
            let board_name = board
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_KANBAN_BOARD);
            let settings_res = if ship.is_some() || auto_merge.is_some() || auto_approve.is_some() {
                manager
                    .get_kanban_board_settings(board_name)
                    .and_then(|mut settings| {
                        if ship.is_some() {
                            settings.ship = ship;
                        }
                        if auto_merge.is_some() {
                            settings.auto_merge = auto_merge;
                        }
                        if auto_approve.is_some() {
                            settings.auto_approve_plan = auto_approve;
                        }
                        manager.set_kanban_board_settings(&settings)
                    })
                    .map(|_| ())
            } else {
                Ok(())
            };
            match settings_res {
                Err(e) => Err(e.to_string()),
                Ok(()) => manager
                    .plan_epic(
                        bot_id,
                        coder_bot_id,
                        reviewer_bot_id,
                        board.as_deref(),
                        &spec,
                    )
                    .await
                    .map(|(session, board)| Some(ServerFrame::EpicPlanned { session, board }))
                    .map_err(|e| e.to_string()),
            }
        }
        ClientFrame::ListPlaybooks => {
            manager
                .list_playbooks()
                .await
                .map(|(playbooks, capabilities)| {
                    Some(ServerFrame::PlaybooksList {
                        playbooks,
                        capabilities,
                    })
                })
        }
        ClientFrame::InitPlaybook { name } => manager.init_playbook(&name).await.map(
            |(summary, handbook_md, guides, observations, queue_lines)| {
                Some(ServerFrame::PlaybookDetail {
                    summary,
                    handbook_md,
                    guides,
                    observations,
                    queue_lines,
                })
            },
        ),
        ClientFrame::GetPlaybook { name } => manager.get_playbook(&name).await.map(
            |(summary, handbook_md, guides, observations, queue_lines)| {
                Some(ServerFrame::PlaybookDetail {
                    summary,
                    handbook_md,
                    guides,
                    observations,
                    queue_lines,
                })
            },
        ),
        ClientFrame::ReadPlaybookDoc { playbook, rel_path } => manager
            .read_playbook_doc(&playbook, &rel_path)
            .await
            .map(|content| {
                Some(ServerFrame::PlaybookDoc {
                    playbook,
                    rel_path,
                    content,
                })
            }),
        ClientFrame::SearchPlaybook {
            playbook,
            query,
            limit,
            context,
        } => manager
            .search_playbook(&playbook, &query, limit, context)
            .await
            .map(|hits| {
                Some(ServerFrame::PlaybookSearchResults {
                    playbook,
                    query,
                    hits,
                })
            }),
        ClientFrame::AddPlaybookQueue { playbook, targets } => {
            manager.add_playbook_queue(&playbook, &targets).await.map(
                |(summary, handbook_md, guides, observations, queue_lines)| {
                    Some(ServerFrame::PlaybookDetail {
                        summary,
                        handbook_md,
                        guides,
                        observations,
                        queue_lines,
                    })
                },
            )
        }
        ClientFrame::ContributePlaybook {
            playbook,
            title,
            body,
            tags,
            stack,
            skill_level,
        } => match manager
            .contribute_playbook(
                &playbook,
                &title,
                "user",
                &body,
                &tags,
                &stack,
                skill_level.as_deref(),
            )
            .await
        {
            Ok(_) => manager.get_playbook(&playbook).await.map(
                |(summary, handbook_md, guides, observations, queue_lines)| {
                    Some(ServerFrame::PlaybookDetail {
                        summary,
                        handbook_md,
                        guides,
                        observations,
                        queue_lines,
                    })
                },
            ),
            Err(e) => Err(e),
        },
        ClientFrame::IngestPlaybookSource {
            playbook,
            target,
            bot_id,
            lang,
            vision,
            text_only,
            max_frames,
        } => {
            let mgr = Arc::clone(manager);
            let out = out_tx.deferred();
            tokio::spawn(async move {
                match mgr
                    .ingest_playbook_source(
                        &playbook, &target, bot_id, lang, vision, text_only, max_frames,
                    )
                    .await
                {
                    Ok(_) => {
                        if let Ok((summary, handbook_md, guides, observations, queue_lines)) =
                            mgr.get_playbook(&playbook).await
                        {
                            let _ = out
                                .send(ServerFrame::PlaybookDetail {
                                    summary,
                                    handbook_md,
                                    guides,
                                    observations,
                                    queue_lines,
                                })
                                .await;
                        }
                    }
                    Err(message) => {
                        let _ = out
                            .send(ServerFrame::Error {
                                code: "playbook_ingest_failed".to_owned(),
                                message,
                            })
                            .await;
                    }
                }
            });
            Ok(None)
        }
        ClientFrame::RunPlaybookQueue {
            playbook,
            bot_id,
            lang,
            synthesize_after,
        } => {
            let mgr = Arc::clone(manager);
            let out = out_tx.deferred();
            tokio::spawn(async move {
                match mgr
                    .run_playbook_queue(&playbook, bot_id, lang, synthesize_after)
                    .await
                {
                    Ok(_) => {
                        if let Ok((summary, handbook_md, guides, observations, queue_lines)) =
                            mgr.get_playbook(&playbook).await
                        {
                            let _ = out
                                .send(ServerFrame::PlaybookDetail {
                                    summary,
                                    handbook_md,
                                    guides,
                                    observations,
                                    queue_lines,
                                })
                                .await;
                        }
                    }
                    Err(message) => {
                        let _ = out
                            .send(ServerFrame::Error {
                                code: "playbook_queue_failed".to_owned(),
                                message,
                            })
                            .await;
                    }
                }
            });
            Ok(None)
        }
        ClientFrame::SynthesizePlaybook {
            playbook,
            topic,
            bot_id,
            lang,
            min_guide_sources,
        } => {
            let mgr = Arc::clone(manager);
            let out = out_tx.deferred();
            tokio::spawn(async move {
                match mgr
                    .synthesize_playbook(
                        &playbook,
                        topic.as_deref(),
                        bot_id,
                        lang,
                        min_guide_sources,
                    )
                    .await
                {
                    Ok(_) => {
                        if let Ok((summary, handbook_md, guides, observations, queue_lines)) =
                            mgr.get_playbook(&playbook).await
                        {
                            let _ = out
                                .send(ServerFrame::PlaybookDetail {
                                    summary,
                                    handbook_md,
                                    guides,
                                    observations,
                                    queue_lines,
                                })
                                .await;
                        }
                    }
                    Err(message) => {
                        let _ = out
                            .send(ServerFrame::Error {
                                code: "playbook_synthesize_failed".to_owned(),
                                message,
                            })
                            .await;
                    }
                }
            });
            Ok(None)
        }
        ClientFrame::ConsultPlaybook {
            playbook,
            question,
            bot_id,
            lang,
            limit,
        } => {
            let mgr = Arc::clone(manager);
            let out = out_tx.deferred();
            tokio::spawn(async move {
                match mgr
                    .consult_playbook(&playbook, &question, bot_id, lang, limit)
                    .await
                {
                    Ok((answer, citations)) => {
                        let _ = out
                            .send(ServerFrame::PlaybookConsultResult {
                                playbook,
                                question,
                                answer,
                                citations,
                            })
                            .await;
                    }
                    Err(message) => {
                        let _ = out
                            .send(ServerFrame::Error {
                                code: "playbook_consult_failed".to_owned(),
                                message,
                            })
                            .await;
                    }
                }
            });
            Ok(None)
        }
        // v0.4 Competitive Upgrades
        ClientFrame::SetBotSandbox {
            bot_id,
            mode,
            image,
            network_none,
        } => manager
            .set_bot_sandbox(bot_id, mode, image.as_deref(), network_none)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListBotSandboxes => manager
            .list_bot_sandboxes()
            .map(|sandboxes| Some(ServerFrame::BotSandboxes { sandboxes }))
            .map_err(|e| e.to_string()),
        ClientFrame::SetHostAuth {
            host_id,
            auth_token_env,
        } => manager
            .set_host_auth(host_id, auth_token_env.as_deref())
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListChannels => Ok(Some(ServerFrame::ChannelStatuses {
            channels: manager.channel_statuses(),
        })),
        ClientFrame::ReportChannelStatus { report } => {
            manager.report_channel_status(report);
            Ok(None)
        }
        ClientFrame::SendToChannel {
            target,
            text,
            file,
            bot_id,
        } => {
            let file = file.as_deref().map(str::trim).filter(|f| !f.is_empty());
            let report = match file.map(|path| manager.register_channel_file(None, path, None)) {
                Some(Err(err)) => hespa_proto::ChannelSendReport {
                    target: target.trim().to_owned(),
                    delivered_to: Vec::new(),
                    files: 0,
                    error: Some(err),
                },
                registered => {
                    let files = registered.and_then(Result::ok).into_iter().collect();
                    manager
                        .send_to_channel(&target, &text, files, bot_id, None)
                        .await
                }
            };
            Ok(Some(ServerFrame::ChannelSent { report }))
        }
        ClientFrame::ChannelDeliveryResult { id, chats, error } => {
            manager.channel_delivery_result(id, chats, error);
            Ok(None)
        }
        ClientFrame::ListPairingCodes => manager
            .list_pairing_codes()
            .map(|codes| Some(ServerFrame::PairingCodes { codes }))
            .map_err(|e| e.to_string()),
        ClientFrame::CreatePairingCode {
            channel,
            external_id,
            display_name,
        } => manager
            .create_pairing_code(channel, &external_id, &display_name)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ApprovePairingCode { code } => manager
            .resolve_pairing_code(&code, true)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::RejectPairingCode { code } => manager
            .resolve_pairing_code(&code, false)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListChannelChats { channel } => manager
            .list_channel_chats(channel)
            .map(|chats| Some(ServerFrame::ChannelChats { channel, chats }))
            .map_err(|e| e.to_string()),
        ClientFrame::ListIdentityLinks => manager
            .list_identity_links()
            .map(|groups| Some(ServerFrame::IdentityLinks { groups }))
            .map_err(|e| e.to_string()),
        ClientFrame::LinkIdentities { identities } => manager
            .link_identities(&identities)
            .and_then(|_| manager.list_identity_links())
            .map(|groups| Some(ServerFrame::IdentityLinks { groups }))
            .map_err(|e| e.to_string()),
        ClientFrame::UnlinkIdentity { identity } => manager
            .unlink_identity(&identity)
            .and_then(|_| manager.list_identity_links())
            .map(|groups| Some(ServerFrame::IdentityLinks { groups }))
            .map_err(|e| e.to_string()),
        ClientFrame::ReportOutboundDeadLetter {
            channel,
            target,
            bot,
            preview,
            error,
            attempts,
            first_failed_at,
        } => manager
            .report_outbound_dead_letter(
                channel,
                &target,
                bot.as_deref(),
                &preview,
                &error,
                attempts,
                first_failed_at,
            )
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::InstallLibrarySkill {
            source_url,
            pinned_sha,
        } => match manager
            .install_library_skill(&source_url, pinned_sha.as_deref())
            .await
        {
            Ok(_) => manager
                .list_library()
                .map(|items| Some(ServerFrame::Library { items }))
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        },
        ClientFrame::CurateLibraryItem {
            item_id,
            pinned,
            archived,
        } => manager
            .curate_library_item(item_id, pinned, archived)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListLibraryMeta => manager
            .list_library_meta()
            .map(|items| Some(ServerFrame::LibraryMeta { items }))
            .map_err(|e| e.to_string()),
        ClientFrame::GetJobScratch { job_id } => manager
            .get_job_scratch(job_id)
            .map(|scratch| Some(ServerFrame::JobScratch { job_id, scratch }))
            .map_err(|e| e.to_string()),
        ClientFrame::UpdateJobScratch { job_id, scratch } => manager
            .update_job_scratch(job_id, &scratch)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::SetKanbanContract {
            task_id,
            completion_contract,
        } => manager
            .set_kanban_contract(task_id, completion_contract.as_deref())
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::ListKanbanContracts => manager
            .list_kanban_contracts()
            .map(|contracts| Some(ServerFrame::KanbanContracts { contracts }))
            .map_err(|e| e.to_string()),
        // Scientific Recursive Self-Improvement (Layer A: ACE/GEPA/Memento + Layer B: DGM/HGM/SICA)
        ClientFrame::ListEvolution => evolution_snapshot_frame(manager).map(Some),
        ClientFrame::MineFriction { bot_id } => match manager.mine_friction(bot_id) {
            Ok(_) => evolution_snapshot_frame(manager).map(Some),
            Err(e) => Err(e.to_string()),
        },
        ClientFrame::EvolveBot { bot_id } => {
            let mgr = Arc::clone(manager);
            let out = out_tx.deferred();
            tokio::spawn(async move {
                match mgr.evolve_bot(bot_id).await {
                    Ok(_) => {
                        if let Ok(snap) = evolution_snapshot_frame(&mgr) {
                            let _ = out.send(snap).await;
                        }
                    }
                    Err(err) => {
                        let _ = out
                            .send(ServerFrame::Error {
                                code: "evolution_reflect_failed".to_owned(),
                                message: err.to_string(),
                            })
                            .await;
                    }
                }
            });
            Ok(None)
        }
        ClientFrame::PromoteEvolutionCandidate { candidate_id } => manager
            .promote_evolution_candidate(candidate_id)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::RejectEvolutionCandidate { candidate_id } => manager
            .reject_evolution_candidate(candidate_id)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::RollbackEvolutionCandidate { candidate_id } => manager
            .rollback_evolution_candidate(candidate_id)
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::CreateEvolutionCampaign { spec } => {
            match manager.create_evolution_campaign(&spec) {
                Ok(_) => evolution_snapshot_frame(manager).map(Some),
                Err(e) => Err(e.to_string()),
            }
        }
        ClientFrame::StepEvolutionCampaign { campaign_id } => {
            let mgr = Arc::clone(manager);
            let out = out_tx.deferred();
            tokio::spawn(async move {
                match mgr.step_evolution_campaign(campaign_id).await {
                    Ok(_) => {
                        if let Ok(snap) = evolution_snapshot_frame(&mgr) {
                            let _ = out.send(snap).await;
                        }
                    }
                    Err(err) => {
                        let _ = out
                            .send(ServerFrame::Error {
                                code: "evolution_step_failed".to_owned(),
                                message: err.to_string(),
                            })
                            .await;
                    }
                }
            });
            Ok(None)
        }
        ClientFrame::DeleteEvolutionCampaign { campaign_id } => {
            match manager.delete_evolution_campaign(campaign_id).await {
                Ok(()) => evolution_snapshot_frame(manager).map(Some),
                Err(e) => Err(e.to_string()),
            }
        }
        ClientFrame::DiscardEvolutionVariant { variant_id } => manager
            .discard_evolution_variant(variant_id)
            .await
            .map(|_| None)
            .map_err(|e| e.to_string()),
        ClientFrame::GetAutoConfirm => Ok(Some(ServerFrame::AutoConfirmSettings {
            memory: manager.auto_confirm_memory(),
            evolution: manager.auto_confirm_evolution(),
        })),
        ClientFrame::SetAutoConfirm { memory, evolution } => {
            manager.set_auto_confirm(memory, evolution);
            Ok(Some(ServerFrame::AutoConfirmSettings { memory, evolution }))
        }
        ClientFrame::BackupDatabases => {
            manager.backup_databases_online().await.map(|(dir, files)| {
                Some(ServerFrame::DatabasesBackedUp {
                    dir: dir.display().to_string(),
                    files,
                })
            })
        }
        // Self-update requests reply via an `update_status` broadcast from the updater.
        ClientFrame::CheckForUpdate => Ok(update_reply(manager, UpdateCommand::Check).await),
        ClientFrame::ApplyUpdate => Ok(update_reply(manager, UpdateCommand::Apply).await),
        ClientFrame::SetAutoUpdate { enabled } => {
            Ok(update_reply(manager, UpdateCommand::SetAuto(enabled)).await)
        }
        ClientFrame::AckUpdateNotes => Ok(update_reply(manager, UpdateCommand::AckNotes).await),
        // Remote access: device pairing, signed-in Web PWA devices, test notifications.
        ClientFrame::CreatePairing { ttl_secs } => {
            let pairing = manager.remote().create_pairing(ttl_secs).await;
            manager.record_audit(
                None,
                None,
                "pairing_code",
                &format!(
                    "created a device pairing code for {} (valid until {})",
                    pairing.base_url,
                    pairing.expires_at.format("%H:%M:%S UTC")
                ),
            );
            Ok(Some(ServerFrame::PairingCreated { pairing }))
        }
        ClientFrame::ListWebSessions => Ok(Some(web_sessions_frame(manager).await)),
        ClientFrame::RevokeWebSession { id } => {
            let removed = manager.remote().revoke(&id);
            if removed.is_empty() {
                Err(format!("no signed-in device `{id}`"))
            } else {
                manager.record_audit(
                    None,
                    None,
                    "web_session_revoked",
                    &format!("signed out Web PWA device(s): {}", removed.join(", ")),
                );
                Ok(Some(web_sessions_frame(manager).await))
            }
        }
        ClientFrame::SendTestNotification { priority } => {
            let channels = manager.send_test_notification(priority).await;
            Ok(Some(ServerFrame::TestNotificationSent { channels }))
        }
        // "What needs me?" cockpit
        ClientFrame::ListNeedsYou { include_remote } => manager
            .needs_you(include_remote)
            .await
            .map(|snapshot| Some(ServerFrame::NeedsYou { snapshot }))
            .map_err(|e| e.to_string()),
        ClientFrame::HubOverview { include_remote } => manager
            .hub_overview(include_remote)
            .await
            .map(|overview| Some(ServerFrame::HubOverview { overview }))
            .map_err(|e| e.to_string()),
        ClientFrame::HubSend {
            target,
            text,
            origin,
        } => manager
            .hub_send(&target, &text, origin)
            .await
            .map(|request| Some(ServerFrame::HubRequestUpdated { request }))
            .map_err(|e| e.to_string()),
        ClientFrame::HubCancel { correlation_id } => manager
            .hub_cancel(correlation_id)
            .await
            .map(|request| Some(ServerFrame::HubRequestUpdated { request }))
            .map_err(|e| e.to_string()),
        ClientFrame::HubSubmit { submission } => match peer {
            Some(grant) => manager
                .hub_submit(grant, submission)
                .await
                .map(|correlation_id| Some(ServerFrame::HubSubmitted { correlation_id }))
                .map_err(|e| e.to_string()),
            None => Err("hub_submit needs a peer token (`hespa hub token create`)".to_owned()),
        },
        ClientFrame::HubPoll { correlation_ids } => match peer {
            Some(grant) => Ok(Some(ServerFrame::HubReplies {
                replies: manager.hub_poll(grant, &correlation_ids).await,
            })),
            None => Err("hub_poll needs a peer token (`hespa hub token create`)".to_owned()),
        },
        ClientFrame::ListBridgeClaims => Ok(Some(ServerFrame::BridgeClaims {
            claims: manager.hub().bridges.claims(manager.host_name()),
        })),
        ClientFrame::ListPeerTokens => Ok(Some(ServerFrame::PeerTokens {
            tokens: manager.hub().tokens.list(),
        })),
        ClientFrame::CreatePeerToken { name, scopes } => manager
            .hub()
            .tokens
            .create(&name, &scopes, chrono::Utc::now())
            .map(|(token, secret)| Some(ServerFrame::PeerTokenCreated { token, secret })),
        ClientFrame::RevokePeerToken { id } => {
            let removed = manager.hub().tokens.revoke(&id);
            if removed.is_empty() {
                Err(format!("no peer token `{}`", id.trim()))
            } else {
                Ok(Some(ServerFrame::PeerTokens {
                    tokens: manager.hub().tokens.list(),
                }))
            }
        }
        ClientFrame::NeedsYouAct {
            item_id,
            host,
            action,
        } => manager
            .needs_you_act(&item_id, host.as_deref(), action)
            .await
            .map(|detail| {
                Some(ServerFrame::NeedsYouActed {
                    item_id,
                    host,
                    detail,
                })
            })
            .map_err(|e| e.to_string()),
        ClientFrame::ListRunning => manager
            .mission_control()
            .await
            .map(|snapshot| Some(ServerFrame::MissionControl { snapshot }))
            .map_err(|e| e.to_string()),
        ClientFrame::ParkAct { session_id, action } => manager
            .park_act(session_id, action)
            .await
            .map(|detail| {
                Some(ServerFrame::ParkActed {
                    session_id,
                    action,
                    detail,
                })
            })
            .map_err(|e| e.to_string()),
    };

    match result {
        Ok(Some(reply)) => {
            let _ = out_tx.send(reply).await;
        }
        Ok(None) => {}
        Err(message) => {
            let _ = out_tx
                .send(ServerFrame::Error {
                    code: "request_failed".to_owned(),
                    message,
                })
                .await;
        }
    }
}

pub(super) async fn web_sessions_frame(manager: &SessionManager) -> ServerFrame {
    let cfg = manager.notification_config().await;
    let remote = manager.remote();
    // Warm the reachable-URL cache so notification links can use it.
    remote.reachable(false).await;
    ServerFrame::WebSessions {
        sessions: remote.list_sessions(),
        notify: {
            let mut status = remote.notify_status(&cfg, Utc::now());
            let (held, escalating) = manager.notification_counters();
            status.held = u32::try_from(held).unwrap_or(u32::MAX);
            status.escalating = u32::try_from(escalating).unwrap_or(u32::MAX);
            status
        },
    }
}

pub(super) async fn update_reply(
    manager: &SessionManager,
    cmd: UpdateCommand,
) -> Option<ServerFrame> {
    manager
        .update_command(cmd)
        .await
        .map(|status| ServerFrame::UpdateStatus { status })
}

pub(super) fn evolution_snapshot_frame(manager: &SessionManager) -> Result<ServerFrame, String> {
    let snap = manager.evolution_snapshot().map_err(|e| e.to_string())?;
    Ok(ServerFrame::EvolutionSnapshot {
        episodes: snap.episodes,
        candidates: snap.candidates,
        campaigns: snap.campaigns,
        variants: snap.variants,
        summary: snap.summary,
    })
}

pub(super) async fn forward_or_send_remote(
    manager: &Arc<SessionManager>,
    remote_proxies: &RemoteProxies,
    host_name: &str,
    session_id: Uuid,
    frame: ClientFrame,
) -> Result<(), String> {
    let key = (host_name.to_ascii_lowercase(), session_id);
    let maybe_tx = {
        let proxies = remote_proxies.read().await;
        proxies.get(&key).map(|p| p.cmd_tx.clone())
    };
    if let Some(tx) = maybe_tx {
        if tx.send(frame.clone()).await.is_ok() {
            return Ok(());
        }
        let mut proxies = remote_proxies.write().await;
        if proxies.get(&key).is_some_and(|p| p.cmd_tx.is_closed())
            && let Some(stale) = proxies.remove(&key)
        {
            stale.relay_task.abort();
        }
    }
    manager
        .send_remote_frame(host_name, frame)
        .await
        .map_err(|e| e.to_string())
}
