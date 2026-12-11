//! Hespa daemon: single-owner SQLite store, durable session inbox, warm engine
//! process manager, and Axum WebSocket server.

pub mod autopilot;
pub mod backup;
pub mod channel_status;
pub mod ci_events;
pub mod config_file;
pub mod config_validate;
pub mod context_refs;
pub mod dag;
pub mod db;
pub mod deliverables;
pub mod delivery;
pub mod demo;
pub mod endpoint;
pub mod engine_quota;
pub mod engine_tasks;
pub mod evolution;
pub mod gate_integrity;
pub(crate) mod git_cmd;
pub mod github;
pub mod goals;
pub mod hooks;
pub mod hub;
pub mod kanban;
pub mod knowledge;
pub mod library;
pub mod loops;
pub mod maintenance;
pub mod manager;
pub mod manifest;
pub mod mcp;
pub mod memory_ops;
pub mod mesh;
pub(crate) mod net_guard;
pub mod notify;
pub mod openai_api;
pub mod playbooks;
pub mod proc_group;
pub mod remote;
pub mod review_loop;
pub mod scheduler;
pub mod server;
pub mod session_ops;
pub mod shell_exec;
pub mod ship;
pub mod tool_images;
pub mod update;
pub mod watch;
pub mod when;
pub mod worktree;

#[cfg(test)]
mod prompt_flow_tests;

#[cfg(all(test, unix))]
mod proptests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use hespa_engine::replay::ReplayEngineFactory;
    use hespa_proto::{
        Attachment, AuthMode, ClientFrame, CreateBotSpec, EngineKind, EventPayload, InboxMode,
        PROTOCOL_VERSION, PermissionMode, QuotaPolicy, ReasoningEffort, ServerFrame,
    };
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;
    use uuid::Uuid;

    use crate::db::Store;
    use crate::manager::SessionManager;
    use crate::server::build_router;

    #[tokio::test]
    async fn end_to_end_websocket_replay_turn_and_persistence() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(
            Arc::clone(&store),
            engine,
            Some("2.1.336 (Replay)".to_owned()),
            "test-host".to_owned(),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(Arc::clone(&mgr));
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let url = format!("ws://{addr}/ws");
        let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

        // 1. Handshake
        send(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "test".to_owned(),
                client_version: "0.1.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await;
        let ack = recv(&mut ws).await;
        assert!(matches!(
            ack,
            ServerFrame::HelloAck {
                protocol_version: PROTOCOL_VERSION,
                ..
            }
        ));

        // 2. Create bot
        let ws_dir = tmp.path().join("bot-workspace");
        send(
            &mut ws,
            &ClientFrame::CreateBot {
                spec: CreateBotSpec {
                    acp: None,
                    name: "nova".to_owned(),
                    engine: EngineKind::ClaudeCode,
                    workspace_path: ws_dir.to_string_lossy().into_owned(),
                    persona: "Principal Rust engineer.".to_owned(),
                    model: Some("opus".to_owned()),
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions: PermissionMode::Manual,
                },
            },
        )
        .await;
        let main_sid = match recv(&mut ws).await {
            ServerFrame::BotCreated { main_session, .. } => main_session.id,
            other => panic!("unexpected frame: {other:?}"),
        };

        // 3. Subscribe & send message -> triggers ReplayEngineFactory
        send(
            &mut ws,
            &ClientFrame::Subscribe {
                session_id: main_sid,
                after_seq: 0,
                tail: None,
            },
        )
        .await;
        assert!(matches!(recv(&mut ws).await, ServerFrame::Replay { .. }));

        send(
            &mut ws,
            &ClientFrame::SendMessage {
                session_id: main_sid,
                delivery_id: Uuid::new_v4(),
                text: "Run echo ok".to_owned(),
                mode: InboxMode::Queue,
                attachments: vec![Attachment::Image {
                    path: "/tmp/screenshot.png".to_owned(),
                    media_type: "image/png".to_owned(),
                }],
                untrusted: false,
                origin: None,
            },
        )
        .await;

        let mut saw_tool_call = false;
        let mut saw_perm_req = false;
        let mut saw_delta = false;
        let mut saw_done = false;

        let deadline = tokio::time::sleep(Duration::from_secs(5));
        tokio::pin!(deadline);
        while !saw_done {
            tokio::select! {
                _ = &mut deadline => panic!("timed out waiting for TurnComplete"),
                frame = recv(&mut ws) => {
                    if let ServerFrame::Event { event } = frame {
                        match event.payload {
                            EventPayload::ToolCall { tool_name, .. } if tool_name == "Bash" => saw_tool_call = true,
                            EventPayload::PermissionRequest { tool_name, .. } if tool_name == "Write" => saw_perm_req = true,
                            EventPayload::TextDelta { .. } => saw_delta = true,
                            EventPayload::TurnComplete { is_error: false, .. } => saw_done = true,
                            _ => {}
                        }
                    }
                }
            }
        }

        assert!(saw_tool_call);
        assert!(saw_perm_req);
        assert!(saw_delta);

        // 4. Verify durable replay persisted final states (no deltas!)
        let persisted = store.replay_events(main_sid, 0).unwrap();
        assert!(!persisted.is_empty());
        assert!(persisted.iter().all(|e| e.payload.is_durable()));

        server_task.abort();
    }

    #[tokio::test]
    async fn end_to_end_v2_ws_frames_and_scheduler_tick() {
        use chrono::Utc;
        use hespa_proto::{
            CreateJobSpec, CreateLibraryItemSpec, JobKind, JobTarget, LibraryItemKind,
            ProposalStatus, UpdateBotSpec,
        };

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(
            Arc::clone(&store),
            engine,
            Some("2.1.336 (Replay)".to_owned()),
            "test-host".to_owned(),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(Arc::clone(&mgr));
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let url = format!("ws://{addr}/ws");
        let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

        send(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "test-v2".to_owned(),
                client_version: "0.2.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await;
        assert!(matches!(
            recv(&mut ws).await,
            ServerFrame::HelloAck {
                protocol_version: PROTOCOL_VERSION,
                ..
            }
        ));

        let ws_dir = tmp.path().join("bot-v2");
        send(
            &mut ws,
            &ClientFrame::CreateBot {
                spec: CreateBotSpec {
                    acp: None,
                    name: "v2bot".to_owned(),
                    engine: EngineKind::ClaudeCode,
                    workspace_path: ws_dir.to_string_lossy().into_owned(),
                    persona: "Initial".to_owned(),
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions: PermissionMode::BypassPermissions,
                },
            },
        )
        .await;
        let bot_id = match recv(&mut ws).await {
            ServerFrame::BotCreated { bot, .. } => bot.id,
            other => panic!("unexpected frame: {other:?}"),
        };

        // UpdateBot
        send(
            &mut ws,
            &ClientFrame::UpdateBot {
                bot_id,
                spec: UpdateBotSpec {
                    persona: Some("Upgraded persona".to_owned()),
                    model: Some(Some("opus".to_owned())),
                    effort: Some(ReasoningEffort::High),
                    ..Default::default()
                },
            },
        )
        .await;
        let updated_bot =
            recv_until(&mut ws, |f| matches!(f, ServerFrame::BotUpdated { .. })).await;
        if let ServerFrame::BotUpdated { bot, persona_sync } = updated_bot {
            assert_eq!(bot.persona, "Upgraded persona");
            assert_eq!(bot.model.as_deref(), Some("opus"));
            assert_eq!(bot.effort, ReasoningEffort::High);
            // The persona edit reports which persona files got the new persona.
            let report = persona_sync.expect("persona edit reports its files");
            assert!(report.changed(), "{report:?}");
            assert_eq!(report.skipped().count(), 0);
        }

        // CreateLibraryItem & AssignLibraryItem -> materializes skill on disk
        send(
            &mut ws,
            &ClientFrame::CreateLibraryItem {
                spec: CreateLibraryItemSpec {
                    kind: LibraryItemKind::Skill,
                    name: "Release Notes".to_owned(),
                    description: "Draft release notes".to_owned(),
                    content: "# Release Notes\nSummarize changes.".to_owned(),
                },
            },
        )
        .await;
        let item_id = match recv_until(&mut ws, |f| matches!(f, ServerFrame::Library { .. })).await
        {
            ServerFrame::Library { items } => items[0].id,
            other => panic!("unexpected frame: {other:?}"),
        };

        send(
            &mut ws,
            &ClientFrame::AssignLibraryItem {
                bot_id,
                item_id,
                assigned: true,
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(f, ServerFrame::BotLibrary { .. })).await,
            ServerFrame::BotLibrary { item_ids, .. } if item_ids == vec![item_id]
        ));
        assert!(
            ws_dir
                .join(".claude/skills/release-notes/SKILL.md")
                .is_file()
        );

        // CreateJob (Heartbeat) + simulate due tick
        send(
            &mut ws,
            &ClientFrame::CreateJob {
                spec: CreateJobSpec {
                    bot_id,
                    name: "health-beat".to_owned(),
                    kind: JobKind::Heartbeat,
                    spec: "60".to_owned(),
                    prompt: "Check daemon logs".to_owned(),
                    target: JobTarget::Thread,
                    active_hours: None,
                    idle_only: true,
                    pre_check_cmd: None,
                    quota_policy: QuotaPolicy::SkipWhenHigh,
                    action: hespa_proto::JobAction::default(),
                    delivery: hespa_proto::JobDelivery::default(),
                    use_local_tz: true,
                    timezone: None,
                    deliver_to: Vec::new(),
                },
            },
        )
        .await;
        let job = match recv_until(&mut ws, |f| matches!(f, ServerFrame::JobUpdated { .. })).await {
            ServerFrame::JobUpdated { job } => job,
            other => panic!("unexpected frame: {other:?}"),
        };
        assert!(job.next_run_at.is_some());

        // Trigger scheduler tick 120s in the future -> advances next_run_at and opens a thread
        let future_now = Utc::now() + chrono::Duration::seconds(120);
        crate::scheduler::tick_due_jobs(&mgr, future_now).await;
        let updated_job = store.get_job(job.id).unwrap();
        assert_eq!(updated_job.last_run_at, Some(future_now));
        assert!(updated_job.next_run_at.unwrap() > future_now);
        let sessions = store.list_sessions(bot_id).unwrap();
        assert!(sessions.iter().any(|s| s.title == "job: health-beat"));

        // Proposals: create via manager, approve via WS
        let proposal = mgr
            .create_proposal(bot_id, None, "- Use German for Postfach titles.", "Pref")
            .unwrap();
        send(
            &mut ws,
            &ClientFrame::ResolveProposal {
                proposal_id: proposal.id,
                approve: true,
            },
        )
        .await;
        let resolved = recv_until(&mut ws, |f| {
            matches!(
                f,
                ServerFrame::ProposalUpdated { proposal: p } if p.status == ProposalStatus::Approved
            )
        })
        .await;
        assert!(matches!(resolved, ServerFrame::ProposalUpdated { .. }));

        // Multi-host registry
        send(
            &mut ws,
            &ClientFrame::AddHost {
                name: "studio".to_owned(),
                ws_url: "ws://studio.ts.net:7420/ws".to_owned(),
                tailscale_name: Some("studio.ts.net".to_owned()),
            },
        )
        .await;
        let host_id = match recv_until(&mut ws, |f| matches!(f, ServerFrame::Hosts { .. })).await {
            ServerFrame::Hosts { hosts } => hosts[0].id,
            other => panic!("unexpected frame: {other:?}"),
        };
        send(&mut ws, &ClientFrame::RemoveHost { host_id }).await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(f, ServerFrame::Hosts { .. })).await,
            ServerFrame::Hosts { hosts } if hosts.is_empty()
        ));

        server_task.abort();
    }

    #[tokio::test]
    async fn end_to_end_v3_fork_knowledge_quota_and_live_mesh() {
        // Start peer daemon (host B) with one bot "remote-ops".
        let peer_tmp = tempfile::tempdir().unwrap();
        let peer_store = Arc::new(Store::open(peer_tmp.path()).unwrap());
        let peer_engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let peer_mgr = SessionManager::new(
            Arc::clone(&peer_store),
            peer_engine,
            Some("2.1.336 (Peer)".to_owned()),
            "peer-studio".to_owned(),
        );
        let peer_ws_dir = peer_tmp.path().join("remote-ops");
        let (_peer_bot, peer_main) = peer_mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "remote-ops".to_owned(),
                engine: EngineKind::Codex,
                workspace_path: peer_ws_dir.to_string_lossy().into_owned(),
                persona: "Remote ops".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer_listener.local_addr().unwrap();
        let peer_app = build_router(Arc::clone(&peer_mgr));
        let peer_task = tokio::spawn(async move {
            let _ = axum::serve(peer_listener, peer_app).await;
        });

        // Start local daemon (host A).
        let local_tmp = tempfile::tempdir().unwrap();
        let local_store = Arc::new(Store::open(local_tmp.path()).unwrap());
        let local_engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let local_mgr = SessionManager::new(
            Arc::clone(&local_store),
            local_engine,
            Some("2.1.336 (Local)".to_owned()),
            "local-mac".to_owned(),
        );
        let local_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = local_listener.local_addr().unwrap();
        let local_app = build_router(Arc::clone(&local_mgr));
        let local_task = tokio::spawn(async move {
            let _ = axum::serve(local_listener, local_app).await;
        });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{local_addr}/ws"))
            .await
            .unwrap();

        // 1. Hello handshake reports engines availability.
        send(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "test-v3".to_owned(),
                client_version: "0.2.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await;
        match recv(&mut ws).await {
            ServerFrame::HelloAck {
                protocol_version,
                engines,
                ..
            } => {
                assert_eq!(protocol_version, PROTOCOL_VERSION);
                assert!(!engines.is_empty());
            }
            other => panic!("expected HelloAck, got {other:?}"),
        }

        // 2. Create bot & ForkSession over WS.
        let bot_dir = local_tmp.path().join("local-bot");
        send(
            &mut ws,
            &ClientFrame::CreateBot {
                spec: CreateBotSpec {
                    acp: None,
                    name: "architect".to_owned(),
                    engine: EngineKind::ClaudeCode,
                    workspace_path: bot_dir.to_string_lossy().into_owned(),
                    persona: "Architect".to_owned(),
                    model: Some("opus".to_owned()),
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions: PermissionMode::BypassPermissions,
                },
            },
        )
        .await;
        let main_session = match recv(&mut ws).await {
            ServerFrame::BotCreated { main_session, .. } => main_session,
            other => panic!("expected BotCreated, got {other:?}"),
        };

        send(
            &mut ws,
            &ClientFrame::ForkSession {
                session_id: main_session.id,
                title: "Branch Experiment".to_owned(),
                at_seq: None,
            },
        )
        .await;
        let forked = match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::SessionUpdated { session } if session.title == "Branch Experiment")
        })
        .await
        {
            ServerFrame::SessionUpdated { session } => session,
            other => panic!("unexpected frame: {other:?}"),
        };
        assert_eq!(forked.parent_id, Some(main_session.id));
        assert_eq!(
            local_store.fork_from_engine_session_id(forked.id).unwrap(),
            Some(main_session.engine_session_id)
        );

        // 3. Knowledge base SaveKnowledge -> ListKnowledge -> SearchKnowledge.
        send(
            &mut ws,
            &ClientFrame::SaveKnowledge {
                name: "mesh-guide".to_owned(),
                content: "# Tailscale Mesh\nUse MagicDNS hostnames for peer daemons.\n".to_owned(),
                overwrite: false,
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::KnowledgeList { .. })).await {
            ServerFrame::KnowledgeList { docs } => {
                assert_eq!(docs.len(), 1);
                assert_eq!(docs[0].name, "mesh-guide");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        // Saving over it needs `overwrite`; a scratch doc can be deleted again.
        send(
            &mut ws,
            &ClientFrame::SaveKnowledge {
                name: "mesh-guide".to_owned(),
                content: "replaced".to_owned(),
                overwrite: false,
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(
                f,
                ServerFrame::Error { .. } | ServerFrame::KnowledgeList { .. }
            )
        })
        .await
        {
            ServerFrame::Error { message, .. } => assert!(message.contains("already exists")),
            other => panic!("unexpected frame: {other:?}"),
        }
        send(
            &mut ws,
            &ClientFrame::SaveKnowledge {
                name: "scratch".to_owned(),
                content: "temporary".to_owned(),
                overwrite: false,
            },
        )
        .await;
        let _ = recv_until(&mut ws, |f| matches!(f, ServerFrame::KnowledgeList { .. })).await;
        send(
            &mut ws,
            &ClientFrame::DeleteKnowledge {
                name: "scratch".to_owned(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::KnowledgeList { .. })).await {
            ServerFrame::KnowledgeList { docs } => {
                assert_eq!(docs.len(), 1);
                assert_eq!(
                    docs[0].content,
                    "# Tailscale Mesh\nUse MagicDNS hostnames for peer daemons.\n"
                );
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        send(
            &mut ws,
            &ClientFrame::SearchKnowledge {
                query: "MagicDNS".to_owned(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::KnowledgeSearchResults { .. })
        })
        .await
        {
            ServerFrame::KnowledgeSearchResults { hits, .. } => {
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].name, "mesh-guide");
                assert!(hits[0].snippet.contains("MagicDNS"));
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // 4. Register live peer host + an offline host, then ListRemoteBots + SendRemoteMessage.
        local_mgr
            .add_host(
                "studio",
                &format!("ws://{peer_addr}/ws"),
                Some("studio.ts.net"),
            )
            .unwrap();
        // Bind then immediately drop a port to get a guaranteed refused connection without waiting.
        let dead_port = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        // Only WebSocket URLs are accepted.
        for bad in ["http://127.0.0.1:1/ws", "studio.ts.net", "ws://"] {
            assert!(local_mgr.add_host("bad", bad, None).is_err(), "{bad}");
        }
        local_mgr
            .add_host(
                "offline-box",
                &format!("ws://127.0.0.1:{dead_port}/ws"),
                None,
            )
            .unwrap();

        send(&mut ws, &ClientFrame::ListRemoteBots).await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::RemoteBots { .. })).await {
            ServerFrame::RemoteBots { hosts } => {
                assert_eq!(hosts.len(), 2);
                let studio = hosts.iter().find(|h| h.host.name == "studio").unwrap();
                assert!(studio.connected);
                assert_eq!(studio.bots.len(), 1);
                assert_eq!(studio.bots[0].name, "remote-ops");
                assert_eq!(studio.bots[0].engine, EngineKind::Codex);

                let offline = hosts.iter().find(|h| h.host.name == "offline-box").unwrap();
                assert!(!offline.connected);
                assert!(offline.bots.is_empty());
                // The reason is reported, not just "offline".
                assert!(offline.error.is_some(), "{offline:?}");
                assert!(studio.error.is_none());
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        send(
            &mut ws,
            &ClientFrame::SendRemoteMessage {
                host_name: "studio".to_owned(),
                bot_name: "remote-ops".to_owned(),
                text: "Ping from local-mac over mesh!".to_owned(),
            },
        )
        .await;
        // Barrier via Ping/Pong confirms SendRemoteMessage completed cleanly.
        send(&mut ws, &ClientFrame::Ping).await;
        let _ = recv_until(&mut ws, |f| matches!(f, ServerFrame::Pong)).await;

        let remote_events = peer_store.replay_events(peer_main.id, 0).unwrap();
        assert!(remote_events.iter().any(|ev| matches!(
            &ev.payload,
            EventPayload::UserMessage { text, .. } if text == "Ping from local-mac over mesh!"
        )));

        // 5. GetQuotaStats over WS.
        send(&mut ws, &ClientFrame::GetQuotaStats).await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::QuotaStats { .. })).await {
            ServerFrame::QuotaStats { stats } => {
                assert!((stats.throttle_pct - 80.0).abs() < 1e-6);
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        local_task.abort();
        peer_task.abort();
    }

    #[tokio::test]
    async fn end_to_end_v4_war_rooms_memory_worktree_checkpoints_audit_and_remote_streaming() {
        use hespa_proto::{EpistemicState, RememberFactSpec, WorktreeActionKind};

        // 1. Start peer daemon (host B) for Live 2-Daemon Remote Session Streaming.
        let peer_tmp = tempfile::tempdir().unwrap();
        let peer_store = Arc::new(Store::open(peer_tmp.path()).unwrap());
        let peer_engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let peer_mgr = SessionManager::new(
            Arc::clone(&peer_store),
            peer_engine,
            Some("2.1.336 (Peer)".to_owned()),
            "peer-dgx".to_owned(),
        );
        let peer_ws_dir = peer_tmp.path().join("remote-coder");
        let (peer_bot, peer_main) = peer_mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "gpu-coder".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: peer_ws_dir.to_string_lossy().into_owned(),
                persona: "Remote GPU coder".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer_listener.local_addr().unwrap();
        let peer_task = tokio::spawn(async move {
            let _ = axum::serve(peer_listener, build_router(peer_mgr)).await;
        });

        // 2. Start local daemon (host A) with a real Git repo workspace.
        let local_tmp = tempfile::tempdir().unwrap();
        let local_store = Arc::new(Store::open(local_tmp.path()).unwrap());
        let local_engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let local_mgr = SessionManager::new(
            Arc::clone(&local_store),
            local_engine,
            Some("2.1.336 (Local)".to_owned()),
            "local-mac".to_owned(),
        );
        local_mgr
            .add_host("dgx", &format!("ws://{peer_addr}/ws"), Some("dgx.ts.net"))
            .unwrap();

        let local_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = local_listener.local_addr().unwrap();
        let local_task = tokio::spawn(async move {
            let _ = axum::serve(local_listener, build_router(Arc::clone(&local_mgr))).await;
        });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{local_addr}/ws"))
            .await
            .unwrap();

        send(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "test-v4".to_owned(),
                client_version: "0.3.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await;
        assert!(matches!(recv(&mut ws).await, ServerFrame::HelloAck { .. }));

        // Initialize a real Git repo for bot "alpha" so checkpoints & worktree actions run for real.
        let alpha_repo = local_tmp.path().join("alpha-repo");
        std::fs::create_dir_all(&alpha_repo).unwrap();
        let run_git = |dir: &std::path::Path, args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Hespa Test")
                .env("GIT_AUTHOR_EMAIL", "test@hespa.dev")
                .env("GIT_COMMITTER_NAME", "Hespa Test")
                .env("GIT_COMMITTER_EMAIL", "test@hespa.dev")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&alpha_repo, &["init"]);
        std::fs::write(alpha_repo.join("app.txt"), "v1\n").unwrap();
        run_git(&alpha_repo, &["add", "app.txt"]);
        run_git(&alpha_repo, &["commit", "-m", "initial"]);

        // Create two bots: alpha (Git repo) & beta (plain dir)
        send(
            &mut ws,
            &ClientFrame::CreateBot {
                spec: CreateBotSpec {
                    acp: None,
                    name: "alpha".to_owned(),
                    engine: EngineKind::ClaudeCode,
                    workspace_path: alpha_repo.to_string_lossy().into_owned(),
                    persona: "Alpha engineer".to_owned(),
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions: PermissionMode::BypassPermissions,
                },
            },
        )
        .await;
        let (alpha_bot, alpha_main) = match recv(&mut ws).await {
            ServerFrame::BotCreated { bot, main_session } => (bot, main_session),
            other => panic!("unexpected frame: {other:?}"),
        };

        let beta_dir = local_tmp.path().join("beta-ws");
        send(
            &mut ws,
            &ClientFrame::CreateBot {
                spec: CreateBotSpec {
                    acp: None,
                    name: "beta".to_owned(),
                    engine: EngineKind::ClaudeCode,
                    workspace_path: beta_dir.to_string_lossy().into_owned(),
                    persona: "Beta reviewer".to_owned(),
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions: PermissionMode::BypassPermissions,
                },
            },
        )
        .await;
        let beta_bot = match recv(&mut ws).await {
            ServerFrame::BotCreated { bot, .. } => bot,
            other => panic!("unexpected frame: {other:?}"),
        };

        // --- A. Cognitive Memory WS Frames ---
        send(
            &mut ws,
            &ClientFrame::RememberMemory {
                spec: RememberFactSpec {
                    bot_id: Some(alpha_bot.id),
                    subject: "release".to_owned(),
                    predicate: "version".to_owned(),
                    object: "0.3.0".to_owned(),
                    valid_from: None,
                    source_session_id: Some(alpha_main.id),
                    source_seq: Some(0),
                    epistemic: EpistemicState::Inferred,
                    base_salience: None,
                },
            },
        )
        .await;
        let mem_fact =
            match recv_until(&mut ws, |f| matches!(f, ServerFrame::MemoryUpdated { .. })).await {
                ServerFrame::MemoryUpdated { fact } => fact,
                other => panic!("unexpected: {other:?}"),
            };
        assert_eq!(mem_fact.epistemic, EpistemicState::Inferred);

        send(
            &mut ws,
            &ClientFrame::ConfirmMemory {
                fact_id: mem_fact.id,
            },
        )
        .await;
        let confirmed = recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::MemoryUpdated { fact } if fact.epistemic == EpistemicState::Confirmed)
        })
        .await;
        assert!(matches!(confirmed, ServerFrame::MemoryUpdated { .. }));

        send(
            &mut ws,
            &ClientFrame::RecallMemory {
                query: "release version".to_owned(),
                bot_id: Some(alpha_bot.id),
                as_of: None,
                limit: 5,
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::MemoryRecalled { .. })).await {
            ServerFrame::MemoryRecalled { hits, .. } => {
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].fact.object, "0.3.0");
            }
            other => panic!("unexpected: {other:?}"),
        }

        // --- B. War-Rooms over WS ---
        send(
            &mut ws,
            &ClientFrame::CreateRoom {
                name: "launch-war-room".to_owned(),
                bot_ids: vec![alpha_bot.id, beta_bot.id],
            },
        )
        .await;
        let room = match recv_until(&mut ws, |f| matches!(f, ServerFrame::RoomUpdated { .. })).await
        {
            ServerFrame::RoomUpdated { room } => room,
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(room.bot_ids.len(), 2);

        // Mention only @alpha -> only alpha replies back to the room (and triggers pre-turn checkpoint in alpha_repo!).
        std::fs::write(alpha_repo.join("app.txt"), "v1-dirty-before-turn\n").unwrap();
        send(
            &mut ws,
            &ClientFrame::SendRoomMessage {
                room_id: room.id,
                text: "@alpha please check readiness".to_owned(),
            },
        )
        .await;

        let bot_reply = recv_until(&mut ws, |f| {
            matches!(
                f,
                ServerFrame::RoomMessageAdded { message } if message.sender == "alpha" && message.sender_bot_id == Some(alpha_bot.id)
            )
        })
        .await;
        assert!(matches!(bot_reply, ServerFrame::RoomMessageAdded { .. }));

        send(&mut ws, &ClientFrame::ListRoomMessages { room_id: room.id }).await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::RoomMessages { .. })).await {
            ServerFrame::RoomMessages { messages, .. } => {
                // User message + alpha's single reply (hard cap: no cascade to beta!)
                assert_eq!(messages.len(), 2);
                assert_eq!(messages[0].sender, "user");
                assert_eq!(messages[1].sender, "alpha");
            }
            other => panic!("unexpected: {other:?}"),
        }

        // --- C. Automatic Pre-Turn Checkpoints & /rewind over WS ---
        send(
            &mut ws,
            &ClientFrame::ListCheckpoints {
                session_id: alpha_main.id,
            },
        )
        .await;
        let checkpoints =
            match recv_until(&mut ws, |f| matches!(f, ServerFrame::Checkpoints { .. })).await {
                ServerFrame::Checkpoints { checkpoints, .. } => checkpoints,
                other => panic!("unexpected: {other:?}"),
            };
        assert!(
            !checkpoints.is_empty(),
            "expected automatic pre-turn checkpoint"
        );
        let cp_id = checkpoints[0].id;

        // Corrupt workspace file, then rewind via WS!
        std::fs::write(alpha_repo.join("app.txt"), "CORRUPTED\n").unwrap();
        send(
            &mut ws,
            &ClientFrame::RewindCheckpoint {
                session_id: alpha_main.id,
                checkpoint_id: cp_id,
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(f, ServerFrame::RewindResult { .. })).await,
            ServerFrame::RewindResult { checkpoint_id, .. } if checkpoint_id == cp_id
        ));
        assert_eq!(
            std::fs::read_to_string(alpha_repo.join("app.txt")).unwrap(),
            "v1-dirty-before-turn\n"
        );
        // Clean alpha_repo before merging a worktree into it
        run_git(&alpha_repo, &["checkout", "--", "app.txt"]);

        // --- D. Worktree Diff & Merge over WS ---
        send(
            &mut ws,
            &ClientFrame::CreateThread {
                bot_id: alpha_bot.id,
                title: "WT Feature".to_owned(),
                worktree: true,
                id: None,
                untrusted: false,
            },
        )
        .await;
        let wt_session = match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::SessionUpdated { session } if session.title == "WT Feature")
        })
        .await
        {
            ServerFrame::SessionUpdated { session } => session,
            other => panic!("unexpected: {other:?}"),
        };
        let wt_path = std::path::PathBuf::from(wt_session.worktree_path.as_deref().unwrap());
        std::fs::write(wt_path.join("app.txt"), "v2-from-worktree\n").unwrap();

        send(
            &mut ws,
            &ClientFrame::WorktreeAction {
                session_id: wt_session.id,
                action: WorktreeActionKind::Diff,
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(
                f,
                ServerFrame::WorktreeActionResult {
                    action: WorktreeActionKind::Diff,
                    ..
                }
            )
        })
        .await
        {
            ServerFrame::WorktreeActionResult { output, .. } => {
                assert!(output.contains("+v2-from-worktree"));
            }
            other => panic!("unexpected: {other:?}"),
        }

        send(
            &mut ws,
            &ClientFrame::WorktreeAction {
                session_id: wt_session.id,
                action: WorktreeActionKind::Merge,
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(
                f,
                ServerFrame::WorktreeActionResult {
                    action: WorktreeActionKind::Merge,
                    ..
                }
            )
        })
        .await
        {
            ServerFrame::WorktreeActionResult { output, .. } => {
                assert!(output.contains("Merged `hespa/wt-feature-"));
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(
            std::fs::read_to_string(alpha_repo.join("app.txt")).unwrap(),
            "v2-from-worktree\n"
        );

        // --- E. Live Audit Trail over WS ---
        send(
            &mut ws,
            &ClientFrame::ListAudit {
                bot_id: Some(alpha_bot.id),
                kind: None,
                limit: 50,
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::AuditLog { .. })).await {
            ServerFrame::AuditLog { entries } => {
                let kinds: Vec<&str> = entries.iter().map(|e| e.kind.as_str()).collect();
                assert!(
                    kinds.contains(&"memory_write"),
                    "missing memory_write in {kinds:?}"
                );
                assert!(kinds.contains(&"rewind"), "missing rewind in {kinds:?}");
                assert!(
                    kinds.contains(&"worktree_merge"),
                    "missing worktree_merge in {kinds:?}"
                );
                assert!(
                    kinds.contains(&"tool_call"),
                    "missing tool_call in {kinds:?}"
                );
            }
            other => panic!("unexpected: {other:?}"),
        }

        // --- F. Live 2-Daemon Remote Session Streaming ---
        send(
            &mut ws,
            &ClientFrame::RemoteListSessions {
                host_name: "dgx".to_owned(),
                bot_id: peer_bot.id,
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::RemoteSessions { .. })).await {
            ServerFrame::RemoteSessions {
                host_name,
                sessions,
                ..
            } => {
                assert_eq!(host_name, "dgx");
                assert!(sessions.iter().any(|s| s.id == peer_main.id));
            }
            other => panic!("unexpected: {other:?}"),
        }

        send(
            &mut ws,
            &ClientFrame::RemoteSubscribe {
                host_name: "dgx".to_owned(),
                session_id: peer_main.id,
                after_seq: 0,
                tail: None,
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(f, ServerFrame::RemoteReplay { .. })).await,
            ServerFrame::RemoteReplay {
                host_name,
                session_id,
                ..
            } if host_name == "dgx" && session_id == peer_main.id
        ));

        send(
            &mut ws,
            &ClientFrame::RemoteSendMessage {
                host_name: "dgx".to_owned(),
                session_id: peer_main.id,
                delivery_id: Uuid::new_v4(),
                text: "Stream live from peer daemon!".to_owned(),
            },
        )
        .await;

        let mut saw_remote_user = false;
        let mut saw_remote_tool = false;
        let mut saw_remote_done = false;
        let deadline = tokio::time::sleep(Duration::from_secs(5));
        tokio::pin!(deadline);
        while !saw_remote_done {
            tokio::select! {
                _ = &mut deadline => panic!("timed out waiting for RemoteEvent TurnComplete"),
                frame = recv(&mut ws) => {
                    if let ServerFrame::RemoteEvent { host_name, event } = frame
                        && host_name == "dgx"
                        && event.session_id == peer_main.id
                    {
                        match event.payload {
                            EventPayload::UserMessage { text, .. } if text == "Stream live from peer daemon!" => {
                                saw_remote_user = true;
                            }
                            EventPayload::ToolCall { .. } => saw_remote_tool = true,
                            EventPayload::TurnComplete { is_error: false, .. } => saw_remote_done = true,
                            _ => {}
                        }
                    }
                }
            }
        }
        assert!(saw_remote_user);
        assert!(saw_remote_tool);

        local_task.abort();
        peer_task.abort();
    }

    /// A remote session pages its history when the peer does: the tail window and older
    /// pages travel through the mesh stream. Clients without `paged_history` still get the
    /// whole remote history.
    #[tokio::test]
    async fn remote_sessions_page_history_through_the_mesh_stream() {
        let peer_tmp = tempfile::tempdir().unwrap();
        let peer_store = Arc::new(Store::open(peer_tmp.path()).unwrap());
        let peer_mgr = SessionManager::new(
            Arc::clone(&peer_store),
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "peer-box".to_owned(),
        );
        let (peer_bot, peer_main) = peer_mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "pager".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: peer_tmp.path().join("ws").to_string_lossy().into_owned(),
                persona: String::new(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        for i in 1..=30 {
            peer_store
                .append_event(
                    peer_main.id,
                    peer_bot.id,
                    EventPayload::AssistantText {
                        text: format!("reply {i}"),
                        thinking_duration_ms: None,
                    },
                )
                .unwrap();
        }
        let peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer_listener.local_addr().unwrap();
        let peer_task = tokio::spawn(async move {
            let _ = axum::serve(peer_listener, build_router(peer_mgr)).await;
        });

        let local_tmp = tempfile::tempdir().unwrap();
        let local_mgr = SessionManager::new(
            Arc::new(Store::open(local_tmp.path()).unwrap()),
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "local-box".to_owned(),
        );
        local_mgr
            .add_host("box", &format!("ws://{peer_addr}/ws"), None)
            .unwrap();
        let local_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = local_listener.local_addr().unwrap();
        let local_task = tokio::spawn(async move {
            let _ = axum::serve(local_listener, build_router(local_mgr)).await;
        });

        let connect = |features: Vec<String>| async move {
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{local_addr}/ws"))
                .await
                .unwrap();
            send(
                &mut ws,
                &ClientFrame::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    client_name: "test-remote-paging".to_owned(),
                    client_version: "0.0.0".to_owned(),
                    features,
                },
            )
            .await;
            assert!(matches!(recv(&mut ws).await, ServerFrame::HelloAck { .. }));
            ws
        };
        let subscribe = ClientFrame::RemoteSubscribe {
            host_name: "box".to_owned(),
            session_id: peer_main.id,
            after_seq: 0,
            tail: Some(5),
        };
        let seqs = |events: &[hespa_proto::SessionEvent]| -> Vec<i64> {
            events.iter().map(|e| e.seq).collect()
        };

        // A paging client: the newest 5 events, then an older page through the stream.
        let mut ws = connect(vec![hespa_proto::FEATURE_PAGED_HISTORY.to_owned()]).await;
        send(&mut ws, &subscribe).await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::RemoteReplay { .. })).await {
            ServerFrame::RemoteReplay {
                host_name,
                events,
                window: Some(window),
                ..
            } => {
                assert_eq!(host_name, "box");
                assert_eq!(seqs(&events), vec![26, 27, 28, 29, 30]);
                assert_eq!((window.start_seq, window.has_older), (26, true));
            }
            other => panic!("unexpected: {other:?}"),
        }
        send(
            &mut ws,
            &ClientFrame::RemoteLoadOlderEvents {
                host_name: "box".to_owned(),
                session_id: peer_main.id,
                before_seq: 26,
                limit: 10,
                down_to_seq: None,
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::RemoteOlderEvents { .. })
        })
        .await
        {
            ServerFrame::RemoteOlderEvents {
                host_name,
                session_id,
                before_seq,
                events,
                has_older,
            } => {
                assert_eq!((host_name.as_str(), session_id), ("box", peer_main.id));
                assert_eq!(before_seq, 26);
                assert_eq!(seqs(&events), (16..=25).collect::<Vec<_>>());
                assert!(has_older);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Without a stream there is nothing to page.
        send(
            &mut ws,
            &ClientFrame::RemoteLoadOlderEvents {
                host_name: "box".to_owned(),
                session_id: Uuid::new_v4(),
                before_seq: 10,
                limit: 10,
                down_to_seq: None,
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(f, ServerFrame::Error { .. })).await,
            ServerFrame::Error { message, .. } if message.contains("not subscribed")
        ));

        // A client without `paged_history` gets the whole remote history.
        let mut legacy = connect(Vec::new()).await;
        send(&mut legacy, &subscribe).await;
        match recv_until(&mut legacy, |f| {
            matches!(f, ServerFrame::RemoteReplay { .. })
        })
        .await
        {
            ServerFrame::RemoteReplay { events, window, .. } => {
                assert_eq!(events.len(), 30);
                assert!(window.is_none());
            }
            other => panic!("unexpected: {other:?}"),
        }

        local_task.abort();
        peer_task.abort();
    }

    #[tokio::test]
    async fn end_to_end_v5_goals_loops_kanban_session_ops_deliverables_and_hooks() {
        use hespa_proto::{
            DeliverableKind, ExportFormat, GoalActionKind, GoalContract, GoalStatus, HandoffTarget,
            HookAction, HookConfig, HookEvent, KanbanStatus, KanbanWorkspaceMode, LoopActionKind,
            LoopStatus,
        };

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(
            Arc::clone(&store),
            engine,
            Some("2.1.336 (Replay)".to_owned()),
            "v5-host".to_owned(),
        );

        let ws_dir = tmp.path().join("v5-bot");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "v5coder".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws_dir.to_string_lossy().into_owned(),
                persona: "v5 engineer".to_owned(),
                model: Some("opus".to_owned()),
                effort: ReasoningEffort::High,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        std::fs::write(ws_dir.join("notes.txt"), "hello world\n").unwrap();
        std::fs::write(ws_dir.join("report.pdf"), b"%PDF-1.4 mock").unwrap();
        std::fs::write(
            ws_dir.join("diagram.svg"),
            b"<svg><script>alert(1)</script></svg>",
        )
        .unwrap();
        std::fs::write(ws_dir.join("chart.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        // Pre-seed a hook & an open Kanban task so HelloAck reports accurate counts.
        mgr.upsert_hook(&HookConfig {
            id: "hook-1".to_owned(),
            name: "Echo Hook".to_owned(),
            enabled: true,
            events: vec![HookEvent::GoalAchieved],
            action: HookAction::Shell {
                fail_open: false,
                command: "echo hook_ok".to_owned(),
                timeout_secs: 5,
            },
        })
        .await
        .unwrap();

        let deliv = store
            .register_deliverable(
                Some(main.id),
                &std::fs::canonicalize(ws_dir.join("report.pdf"))
                    .unwrap()
                    .to_string_lossy(),
                "report.pdf",
                DeliverableKind::Document,
                "application/pdf",
                13,
            )
            .unwrap();
        let svg_deliv = store
            .register_deliverable(
                Some(main.id),
                &std::fs::canonicalize(ws_dir.join("diagram.svg"))
                    .unwrap()
                    .to_string_lossy(),
                "diagram.svg",
                DeliverableKind::Image,
                "image/svg+xml",
                35,
            )
            .unwrap();
        let png_deliv = store
            .register_deliverable(
                Some(main.id),
                &std::fs::canonicalize(ws_dir.join("chart.png"))
                    .unwrap()
                    .to_string_lossy(),
                "chart.png",
                DeliverableKind::Image,
                "image/png",
                8,
            )
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, build_router(Arc::clone(&mgr))).await;
        });

        // 1. HTTP GET /deliverables/{id} serves registered file & 404s unknown IDs.
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let ok_resp = http
            .get(format!("http://{addr}/deliverables/{}", deliv.id))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_resp.status().as_u16(), 200);
        assert_eq!(
            ok_resp
                .headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap(),
            "application/pdf"
        );
        assert_eq!(
            ok_resp
                .headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap(),
            "default-src 'none'; sandbox"
        );
        assert_eq!(ok_resp.bytes().await.unwrap().as_ref(), b"%PDF-1.4 mock");

        // SVG MUST be forced to attachment + sandbox CSP; raster PNG stays inline + sandbox CSP.
        let svg_resp = http
            .get(format!("http://{addr}/deliverables/{}", svg_deliv.id))
            .send()
            .await
            .unwrap();
        assert_eq!(svg_resp.status().as_u16(), 200);
        assert_eq!(
            svg_resp
                .headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap(),
            "default-src 'none'; sandbox"
        );
        assert!(
            svg_resp
                .headers()
                .get("content-disposition")
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("attachment;")
        );

        let png_resp = http
            .get(format!("http://{addr}/deliverables/{}", png_deliv.id))
            .send()
            .await
            .unwrap();
        assert_eq!(png_resp.status().as_u16(), 200);
        assert_eq!(
            png_resp
                .headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap(),
            "default-src 'none'; sandbox"
        );
        assert!(
            png_resp
                .headers()
                .get("content-disposition")
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("inline;")
        );

        let miss_resp = http
            .get(format!("http://{addr}/deliverables/nonexistent-id"))
            .send()
            .await
            .unwrap();
        assert_eq!(miss_resp.status().as_u16(), 404);

        // 2. Connect WS client & verify HelloAck v5 counts.
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .unwrap();
        send(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "test-v5".to_owned(),
                client_version: "0.4.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await;
        match recv(&mut ws).await {
            ServerFrame::HelloAck {
                protocol_version,
                hooks_count,
                ..
            } => {
                assert_eq!(protocol_version, 5);
                assert_eq!(hooks_count, 1);
            }
            other => panic!("expected HelloAck, got {other:?}"),
        }

        // 3. TestHook + ListHooks over WS.
        send(
            &mut ws,
            &ClientFrame::TestHook {
                id: "hook-1".to_owned(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::HookTested { .. })).await {
            ServerFrame::HookTested { ok, detail, .. } => {
                assert!(ok, "expected hook test ok, got: {detail}");
                assert!(detail.contains("hook_ok"));
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 4. Goals: SetGoal + user preemption pauses Active goal cleanly.
        send(
            &mut ws,
            &ClientFrame::SetGoal {
                session_id: main.id,
                objective: "Polish release".to_owned(),
                contract: GoalContract {
                    verification: Some("cargo test".to_owned()),
                    ..Default::default()
                },
                subgoals: vec!["Verify docs".to_owned()],
                quality_gates: vec!["true".to_owned()],
                max_turns: 3,
            },
        )
        .await;
        let goal = match recv_until(&mut ws, |f| matches!(f, ServerFrame::GoalUpdated { .. })).await
        {
            ServerFrame::GoalUpdated { goal: Some(g), .. } => g,
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(goal.objective, "Polish release");

        send(
            &mut ws,
            &ClientFrame::GoalAction {
                session_id: main.id,
                action: GoalActionKind::Pause,
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(
                f,
                ServerFrame::GoalUpdated { goal: Some(g), .. } if g.status == GoalStatus::Paused
            ))
            .await,
            ServerFrame::GoalUpdated { .. }
        ));

        // 5. Session Loop: SetLoop + Pause + Stop.
        send(
            &mut ws,
            &ClientFrame::SetLoop {
                session_id: main.id,
                prompt: "Check CI status".to_owned(),
                interval_secs: None,
                max_ticks: 5,
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(
                f,
                ServerFrame::LoopUpdated { session_loop: Some(l), .. } if l.status == LoopStatus::Active
            ))
            .await,
            ServerFrame::LoopUpdated { .. }
        ));
        send(
            &mut ws,
            &ClientFrame::LoopAction {
                session_id: main.id,
                action: LoopActionKind::Stop,
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(
                f,
                ServerFrame::LoopUpdated { session_loop: Some(l), .. } if l.status == LoopStatus::Stopped
            ))
            .await,
            ServerFrame::LoopUpdated { .. }
        ));

        // 6. Kanban: Create parent + child, dispatch promotes & runs parent while child waits!
        send(
            &mut ws,
            &ClientFrame::CreateKanbanTask {
                board: None,
                title: "Step 1".to_owned(),
                body: "First".to_owned(),
                assignee_bot_id: Some(bot.id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
            },
        )
        .await;
        let parent_task = match recv_until(
            &mut ws,
            |f| matches!(f, ServerFrame::KanbanTaskUpdated { task } if task.title == "Step 1"),
        )
        .await
        {
            ServerFrame::KanbanTaskUpdated { task } => task,
            other => panic!("unexpected: {other:?}"),
        };

        send(
            &mut ws,
            &ClientFrame::CreateKanbanTask {
                board: None,
                title: "Step 2".to_owned(),
                body: "Depends on Step 1".to_owned(),
                assignee_bot_id: Some(bot.id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                parent_ids: vec![parent_task.id],
                goal_mode: false,
                quality_gate_cmd: None,
            },
        )
        .await;
        let child_task = match recv_until(
            &mut ws,
            |f| matches!(f, ServerFrame::KanbanTaskUpdated { task } if task.title == "Step 2"),
        )
        .await
        {
            ServerFrame::KanbanTaskUpdated { task } => task,
            other => panic!("unexpected: {other:?}"),
        };

        send(&mut ws, &ClientFrame::DispatchKanban { board: None }).await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::KanbanBoard { .. })).await {
            ServerFrame::KanbanBoard { tasks, .. } => {
                let p = tasks.iter().find(|t| t.id == parent_task.id).unwrap();
                let c = tasks.iter().find(|t| t.id == child_task.id).unwrap();
                assert_eq!(p.status, KanbanStatus::Running);
                assert!(p.session_id.is_some());
                assert_eq!(c.status, KanbanStatus::Todo);
            }
            other => panic!("unexpected: {other:?}"),
        }

        // 7. CompleteContextRef + ExportSession + AskBtw + RunBackground + HandoffSession.
        send(
            &mut ws,
            &ClientFrame::CompleteContextRef {
                session_id: main.id,
                prefix: "@file:notes".to_owned(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::ContextRefCompletions { .. })
        })
        .await
        {
            ServerFrame::ContextRefCompletions { items, .. } => {
                assert!(items.iter().any(|i| i.token == "@file:notes.txt"));
            }
            other => panic!("unexpected: {other:?}"),
        }

        // Seed a secret into session history and verify ExportSession redacts it cleanly.
        store
            .append_event(
                main.id,
                bot.id,
                EventPayload::UserMessage {
                    steered: false,
                    delivery_id: Uuid::new_v4(),
                    text: "Secret key sk-ant-api03-abcdef1234567890".to_owned(),
                    attachments: Vec::new(),
                    origin: None,
                },
            )
            .unwrap();
        let events_before_btw = store.replay_events(main.id, 0).unwrap().len();

        send(
            &mut ws,
            &ClientFrame::ExportSession {
                session_id: main.id,
                format: ExportFormat::Markdown,
                redact_secrets: true,
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::SessionExported { .. })
        })
        .await
        {
            ServerFrame::SessionExported {
                content,
                redacted_count,
                ..
            } => {
                assert!(redacted_count >= 1);
                assert!(!content.contains("sk-ant-api03"));
                assert!(content.contains("[REDACTED]"));
            }
            other => panic!("unexpected: {other:?}"),
        }

        send(
            &mut ws,
            &ClientFrame::AskBtw {
                session_id: main.id,
                question: "Quick check?".to_owned(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::BtwReply { .. })).await {
            ServerFrame::BtwReply { error, answer, .. } => {
                assert!(error.is_none(), "unexpected /btw error: {error:?}");
                assert!(!answer.is_empty());
            }
            other => panic!("unexpected: {other:?}"),
        }
        // /btw MUST NOT mutate the active session's event log!
        assert_eq!(
            store.replay_events(main.id, 0).unwrap().len(),
            events_before_btw
        );

        send(
            &mut ws,
            &ClientFrame::RunBackground {
                bot_id: bot.id,
                prompt: "Run nightly lint".to_owned(),
                title: Some("Nightly Lint".to_owned()),
            },
        )
        .await;
        assert!(matches!(
            recv_until(&mut ws, |f| matches!(f, ServerFrame::BackgroundStarted { .. })).await,
            ServerFrame::BackgroundStarted { session } if session.title == "Nightly Lint"
        ));

        send(
            &mut ws,
            &ClientFrame::HandoffSession {
                session_id: main.id,
                target: HandoffTarget::Telegram,
                chat_id: None,
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::HandoffResult { .. })).await {
            ServerFrame::HandoffResult { ok, detail, .. } => {
                // Unless the host happens to have a live Telegram token, this returns a clear error.
                assert!(!detail.is_empty());
                let _ = ok;
            }
            other => panic!("unexpected: {other:?}"),
        }

        server_task.abort();
    }

    async fn recv_until<F>(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        predicate: F,
    ) -> ServerFrame
    where
        F: Fn(&ServerFrame) -> bool,
    {
        let deadline = tokio::time::sleep(Duration::from_secs(5));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => panic!("timed out waiting for matching ServerFrame"),
                frame = recv(ws) => {
                    if predicate(&frame) {
                        return frame;
                    }
                }
            }
        }
    }

    async fn send(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        frame: &ClientFrame,
    ) {
        let txt = serde_json::to_string(frame).unwrap();
        ws.send(Message::Text(txt.into())).await.unwrap();
    }

    async fn recv(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> ServerFrame {
        while let Some(Ok(msg)) = ws.next().await {
            if let Message::Text(txt) = msg {
                let frame: ServerFrame = serde_json::from_str(txt.as_str()).unwrap();
                // Skip the unsolicited self-update status that follows `hello_ack`.
                if !matches!(frame, ServerFrame::UpdateStatus { .. }) {
                    return frame;
                }
            }
        }
        panic!("websocket closed unexpectedly");
    }

    #[tokio::test]
    async fn end_to_end_v04_ws_frames_sandbox_pairing_scratch_and_contracts() {
        use hespa_proto::{
            ChannelKind, CreateJobSpec, CreateLibraryItemSpec, JobKind, JobTarget,
            KanbanWorkspaceMode, LibraryItemKind, SandboxMode,
        };

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(
            Arc::clone(&store),
            engine,
            Some("2.1.336 (Replay)".to_owned()),
            "test-host".to_owned(),
        );
        mgr.set_default_sandbox_image(Some("hespa-sandbox:v04".to_owned()))
            .await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(Arc::clone(&mgr));
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let url = format!("ws://{addr}/ws");
        let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
        send(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "test-v04".to_owned(),
                client_version: "0.4.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await;
        assert!(matches!(recv(&mut ws).await, ServerFrame::HelloAck { .. }));

        // Create bot + host + job + library item + kanban task
        let ws_dir = tmp.path().join("bot-v04");
        let (bot, _) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "v04bot".to_owned(),
                engine: EngineKind::Codex,
                workspace_path: ws_dir.to_string_lossy().into_owned(),
                persona: "Coder".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let host = mgr
            .add_host("peer-1", "ws://127.0.0.1:19999/ws", None)
            .unwrap();
        let job = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot.id,
                name: "monitor".to_owned(),
                kind: JobKind::Heartbeat,
                spec: "600".to_owned(),
                prompt: "Check".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: hespa_proto::JobAction::default(),
                delivery: hespa_proto::JobDelivery::default(),
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();
        let lib_item = mgr
            .create_library_item(&CreateLibraryItemSpec {
                kind: LibraryItemKind::Skill,
                name: "codex-skill".to_owned(),
                description: "Portable skill".to_owned(),
                content: "# Codex Skill".to_owned(),
            })
            .unwrap();
        mgr.assign_library_item(bot.id, lib_item.id, true).unwrap();
        assert!(
            ws_dir.join(".agents/skills/codex-skill/SKILL.md").is_file(),
            "Codex bot must receive skills in .agents/skills/"
        );

        let task = mgr
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board: None,
                title: "Verify CI".to_owned(),
                body: String::new(),
                assignee_bot_id: Some(bot.id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
                quality_gate_from_agent: false,
            })
            .unwrap();

        // 1. SetBotSandbox + ListBotSandboxes
        send(
            &mut ws,
            &ClientFrame::SetBotSandbox {
                bot_id: bot.id,
                mode: SandboxMode::Docker,
                image: None,
                network_none: true,
            },
        )
        .await;
        let sb_frame = recv_until(&mut ws, |f| matches!(f, ServerFrame::BotSandboxes { .. })).await;
        match sb_frame {
            ServerFrame::BotSandboxes { sandboxes } => {
                assert!(sandboxes.iter().any(|s| {
                    s.bot_id == bot.id && s.mode == SandboxMode::Docker && s.network_none
                }));
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // 2. SetHostAuth
        send(
            &mut ws,
            &ClientFrame::SetHostAuth {
                host_id: host.id,
                auth_token_env: Some("PEER1_TOKEN".to_owned()),
            },
        )
        .await;
        let ha_frame = recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::HostAuthUpdated { .. })
        })
        .await;
        match ha_frame {
            ServerFrame::HostAuthUpdated {
                host_id,
                auth_token_env,
            } => {
                assert_eq!(host_id, host.id);
                assert_eq!(auth_token_env.as_deref(), Some("PEER1_TOKEN"));
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // 3. CreatePairingCode + ApprovePairingCode
        send(
            &mut ws,
            &ClientFrame::CreatePairingCode {
                channel: ChannelKind::Discord,
                external_id: "998877".to_owned(),
                display_name: "Carol".to_owned(),
            },
        )
        .await;
        let created_code =
            match recv_until(&mut ws, |f| matches!(f, ServerFrame::PairingCodes { .. })).await {
                ServerFrame::PairingCodes { codes } => {
                    assert_eq!(codes.len(), 1);
                    codes[0].code.clone()
                }
                other => panic!("unexpected frame: {other:?}"),
            };
        send(
            &mut ws,
            &ClientFrame::ApprovePairingCode {
                code: created_code.clone(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::PairingResolved { .. })
        })
        .await
        {
            ServerFrame::PairingResolved {
                code,
                approved,
                channel,
                external_id,
                persisted,
                ..
            } => {
                // No config path configured for this embedded daemon: nothing written.
                assert!(!persisted);
                assert_eq!(code, created_code);
                assert!(approved);
                assert_eq!(channel, ChannelKind::Discord);
                assert_eq!(external_id, "998877");
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // 4. CurateLibraryItem (archive removes synced SKILL.md!)
        send(
            &mut ws,
            &ClientFrame::CurateLibraryItem {
                item_id: lib_item.id,
                pinned: Some(false),
                archived: Some(true),
            },
        )
        .await;
        let _ = recv_until(&mut ws, |f| matches!(f, ServerFrame::LibraryMeta { .. })).await;
        assert!(
            !ws_dir.join(".agents/skills/codex-skill/SKILL.md").exists(),
            "archiving skill must remove managed SKILL.md from workspace"
        );

        // 5. UpdateJobScratch + GetJobScratch
        send(
            &mut ws,
            &ClientFrame::UpdateJobScratch {
                job_id: job.id,
                scratch: "tick=7".to_owned(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::JobScratch { .. })).await {
            ServerFrame::JobScratch { job_id, scratch } => {
                assert_eq!(job_id, job.id);
                assert_eq!(scratch, "tick=7");
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // 6. SetKanbanContract + UpdateKanbanTask(Done) blocked fail-closed
        send(
            &mut ws,
            &ClientFrame::SetKanbanContract {
                task_id: task.id,
                completion_contract: Some("acme/demo".to_owned()),
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::KanbanContracts { .. })
        })
        .await
        {
            ServerFrame::KanbanContracts { contracts } => {
                assert_eq!(contracts, vec![(task.id, "acme/demo".to_owned())]);
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        send(
            &mut ws,
            &ClientFrame::UpdateKanbanTask {
                task_id: task.id,
                status: Some(hespa_proto::KanbanStatus::Done),
                assignee_bot_id: None,
                reviewer_bot_id: None,
                title: None,
                body: None,
                comment: None,
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::Error { .. })).await {
            ServerFrame::Error { message, .. } => {
                assert!(message.contains("acme/demo"));
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        server_task.abort();
    }

    /// Pairing approvals sent by any WebSocket client (TUI, Web PWA, bridges — not only the
    /// CLI) are persisted by the daemon and survive a restart; channel dead letters land in
    /// the Inbox.
    #[tokio::test]
    async fn pairing_approval_from_any_client_persists_and_dead_letters_reach_inbox() {
        use hespa_proto::{ChannelKind, HespaConfig};

        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            "# operator notes stay intact\n[telegram]\nbot_token_env = \"TG_TOKEN\"\nallowed_chat_ids = [1]\ndefault_bot = \"coder\"\n",
        )
        .unwrap();

        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let mgr = SessionManager::new(
            Arc::clone(&store),
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "test-host".to_owned(),
        );
        mgr.set_config_path(cfg_path.clone());
        mgr.create_bot(&CreateBotSpec {
            acp: None,
            name: "coder".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(Arc::clone(&mgr));
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .unwrap();
        send(
            &mut ws,
            &ClientFrame::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "hespa-tui".to_owned(),
                client_version: "0.1.0".to_owned(),
                features: Vec::new(),
            },
        )
        .await;
        recv_until(&mut ws, |f| matches!(f, ServerFrame::HelloAck { .. })).await;

        let mut codes = Vec::new();
        for external_id in ["777", "888"] {
            send(
                &mut ws,
                &ClientFrame::CreatePairingCode {
                    channel: ChannelKind::Telegram,
                    external_id: external_id.to_owned(),
                    display_name: "Eve".to_owned(),
                },
            )
            .await;
            let ServerFrame::PairingCodes { codes: listed } =
                recv_until(&mut ws, |f| matches!(f, ServerFrame::PairingCodes { .. })).await
            else {
                unreachable!()
            };
            codes.push(
                listed
                    .into_iter()
                    .find(|c| c.external_id == external_id)
                    .unwrap(),
            );
        }

        // Approve like the TUI/Web PWA do (plain WS frame, no CLI involvement).
        send(
            &mut ws,
            &ClientFrame::ApprovePairingCode {
                code: codes[0].code.clone(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| {
            matches!(f, ServerFrame::PairingResolved { .. })
        })
        .await
        {
            ServerFrame::PairingResolved {
                approved,
                external_id,
                persisted,
                persist_error,
                ..
            } => {
                assert!(approved);
                assert_eq!(external_id, "777");
                assert!(persisted, "daemon must persist: {persist_error:?}");
                assert!(persist_error.is_none());
            }
            other => panic!("unexpected frame: {other:?}"),
        }

        // A bridge reports an undeliverable message: the operator sees it in the Inbox.
        send(
            &mut ws,
            &ClientFrame::ReportOutboundDeadLetter {
                channel: ChannelKind::Telegram,
                target: "777".to_owned(),
                bot: Some("coder".to_owned()),
                preview: "Nightly build finished".to_owned(),
                error: "Forbidden: bot was blocked by the user".to_owned(),
                attempts: 57,
                first_failed_at: chrono::Utc::now(),
            },
        )
        .await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::PostfachAdded { .. })).await {
            ServerFrame::PostfachAdded { item, .. } => {
                assert_eq!(item.title, "Undelivered Telegram message");
                assert!(item.summary.contains("`777`"));
                assert!(item.summary.contains("57 attempts"));
                assert!(item.summary.contains("blocked by the user"));
                assert!(item.summary.contains("Nightly build finished"));
                assert!(!item.read);
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        send(&mut ws, &ClientFrame::ListPostfach { unread_only: true }).await;
        match recv_until(&mut ws, |f| matches!(f, ServerFrame::Postfach { .. })).await {
            ServerFrame::Postfach { items } => {
                assert!(
                    items
                        .iter()
                        .any(|i| i.title == "Undelivered Telegram message")
                );
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        // The other pending code keeps its original TTL; rejecting it writes nothing.
        let pending = mgr.list_pairing_codes().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].code, codes[1].code);
        assert_eq!(pending[0].expires_at, codes[1].expires_at);
        let before = std::fs::read_to_string(&cfg_path).unwrap();
        mgr.resolve_pairing_code(&codes[1].code, false).unwrap();
        assert_eq!(std::fs::read_to_string(&cfg_path).unwrap(), before);
        server_task.abort();

        // "Restart": bridges are started from config.toml, whose allowlist now authorizes
        // the chat approved from a non-CLI client.
        let raw = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(raw.contains("# operator notes stay intact"));
        let cfg: HespaConfig = toml::from_str(&raw).unwrap();
        let tg = cfg.telegram.unwrap();
        assert_eq!(tg.allowed_chat_ids, vec![1, 777]);
        assert!(!tg.allowed_chat_ids.contains(&888));
        assert!(crate::config_file::backup_ring_path(&cfg_path, 1).exists());
    }
}
