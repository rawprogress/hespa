use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use hespa_engine::{EngineCapabilities, EngineHealth};
use hespa_proto::{AuthMode, PermissionMode, ReasoningEffort, SandboxMode, TurnUsage};

use super::*;

struct RecordingHandle {
    tx: Mutex<Option<mpsc::Sender<EventPayload>>>,
    stops: Arc<AtomicUsize>,
}

impl EngineHandle for RecordingHandle {
    fn send_user_message<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _delivery_id: Uuid,
        text: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let reply = format!("echo:{text}");
        Box::pin(async move {
            let tx = self.tx.lock().await.clone();
            if let Some(tx) = tx {
                let _ = tx
                    .send(EventPayload::TurnComplete {
                        usage: TurnUsage::default(),
                        is_error: false,
                        result_text: Some(reply),
                    })
                    .await;
            }
            Ok(())
        })
    }

    fn respond_permission<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _request_id: &'life1 str,
        _behavior: PermissionBehavior,
        _original_input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }

    fn interrupt<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }

    fn stop<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.stops.fetch_add(1, Ordering::SeqCst);
            self.tx.lock().await.take();
            Ok(())
        })
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            supports_streaming: true,
            supports_resume: true,
            supports_interrupt: true,
            supports_interactive_permissions: true,
        }
    }
}

struct RecordingFactory {
    launches: Arc<Mutex<Vec<LaunchConfig>>>,
    stops: Arc<AtomicUsize>,
}

impl EngineFactory for RecordingFactory {
    fn spawn<'life0, 'async_trait>(
        &'life0 self,
        config: LaunchConfig,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        (Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>),
                        EngineError,
                    >,
                > + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.launches.lock().await.push(config);
            let (tx, rx) = mpsc::channel(16);
            let handle: Box<dyn EngineHandle> = Box::new(RecordingHandle {
                tx: Mutex::new(Some(tx)),
                stops: Arc::clone(&self.stops),
            });
            Ok((handle, rx))
        })
    }

    fn check_health<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<EngineHealth, EngineError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async {
            Ok(EngineHealth {
                binary_path: "recording-test".to_owned(),
                version: "test".to_owned(),
                logged_in: true,
                auth_method: None,
                subscription_type: None,
            })
        })
    }
}

async fn wait_until_turn_complete(bcast: &mut broadcast::Receiver<DaemonBroadcast>) {
    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("timed out waiting for TurnComplete"),
            msg = bcast.recv() => {
                if let Ok(DaemonBroadcast::Event(ev)) = msg
                    && matches!(ev.payload, EventPayload::TurnComplete { .. })
                {
                    return;
                }
            }
        }
    }
}

#[tokio::test]
async fn update_bot_effort_restarts_idle_warm_process_with_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let stops = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::clone(&stops),
    });
    let mgr = SessionManager::new(store, factory, None, "test-host".to_owned());
    let mut bcast = mgr.subscribe();

    let ws = tmp.path().join("effort-bot");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "thinker".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Deep thinker".to_owned(),
            model: Some("opus".to_owned()),
            effort: ReasoningEffort::Low,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // Turn 1: spawns fresh process with effort=Low, resume=false.
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "turn 1".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    wait_until_turn_complete(&mut bcast).await;

    {
        let recorded = launches.lock().await;
        assert_eq!(recorded.len(), 1);
        assert!(!recorded[0].resume);
        assert_eq!(recorded[0].engine_session_id, main.engine_session_id);
        assert_eq!(recorded[0].effort, ReasoningEffort::Low);
    }

    // Persona-only update must NOT stop the idle warm process.
    mgr.update_bot(
        bot.id,
        &UpdateBotSpec {
            persona: Some("Still thinking".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(stops.load(Ordering::SeqCst), 0);

    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "turn 2".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    wait_until_turn_complete(&mut bcast).await;
    assert_eq!(launches.lock().await.len(), 1);

    // Changing effort stops the idle warm process immediately.
    let updated = mgr
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                effort: Some(ReasoningEffort::XHigh),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.effort, ReasoningEffort::XHigh);
    assert_eq!(stops.load(Ordering::SeqCst), 1);

    // Turn 3: respawns with resume=true, same engine_session_id, and effort=XHigh.
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "turn 3".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    wait_until_turn_complete(&mut bcast).await;

    let recorded = launches.lock().await;
    assert_eq!(recorded.len(), 2);
    assert!(recorded[1].resume);
    assert_eq!(recorded[1].engine_session_id, main.engine_session_id);
    assert_eq!(recorded[1].effort, ReasoningEffort::XHigh);
}

#[tokio::test]
async fn concurrent_send_message_serializes_spawn_and_runs_both_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let stops = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops,
    });
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());
    let mut bcast = mgr.subscribe();

    let ws = tmp.path().join("concurrent-bot");
    let (_bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "concurrent".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Test".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    let (r1, r2) = tokio::join!(
        mgr.send_message(
            main.id,
            Uuid::new_v4(),
            "first".to_owned(),
            InboxMode::Queue,
        ),
        mgr.send_message(
            main.id,
            Uuid::new_v4(),
            "second".to_owned(),
            InboxMode::Queue,
        ),
    );
    r1.unwrap();
    r2.unwrap();

    wait_until_turn_complete(&mut bcast).await;
    wait_until_turn_complete(&mut bcast).await;

    assert_eq!(
        launches.lock().await.len(),
        1,
        "concurrent send_message must spawn exactly one warm process"
    );
    let events = store.replay_events(main.id, 0).unwrap();
    let completed = events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::TurnComplete { .. }))
        .count();
    assert_eq!(completed, 2);
}

#[tokio::test]
async fn boot_recovers_crashed_turns_blocks_orphaned_kanban_and_drains_pending_inbox() {
    let tmp = tempfile::tempdir().unwrap();
    let (session_id, crashed_task_id) = {
        let store = Store::open(tmp.path()).unwrap();
        let ws = tmp.path().join("recover-bot");
        let (bot, main) = store
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "recover".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Recover".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::Manual,
            })
            .unwrap();
        let crashed_item = store
            .enqueue_inbox(
                main.id,
                Uuid::new_v4(),
                "crashed mid-turn",
                InboxMode::Queue,
                &[],
            )
            .unwrap()
            .unwrap();
        let _queued_followup = store
            .enqueue_inbox(
                main.id,
                Uuid::new_v4(),
                "queued follow-up",
                InboxMode::Queue,
                &[],
            )
            .unwrap()
            .unwrap();
        // Simulate crash while first item was in 'running' state and second sat in 'pending'.
        let claimed = store.claim_next_inbox(main.id).unwrap().unwrap();
        assert_eq!(claimed.id, crashed_item.id);
        store
            .update_session_status(main.id, SessionStatus::Running)
            .unwrap();

        let task = store
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board: Some("default".to_owned()),
                title: "Mid-flight task".to_owned(),
                body: "Running when daemon died".to_owned(),
                assignee_bot_id: Some(bot.id),
                reviewer_bot_id: None,
                workspace_mode: hespa_proto::KanbanWorkspaceMode::BotCwd,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
                quality_gate_from_agent: false,
            })
            .unwrap();
        store
            .set_kanban_runtime_state(
                task.id,
                hespa_proto::KanbanStatus::Running,
                Some(main.id),
                None,
                &[],
                0,
                None,
            )
            .unwrap();
        (main.id, task.id)
    };

    // Re-open Store and start fresh SessionManager with `[autopilot]
    // resume_after_restart = false`: crashed 'running' row must be marked 'failed' with a
    // SystemNotice (NOT re-dispatched), orphaned Kanban task must become 'blocked', and
    // the truly queued 'pending' follow-up must drain automatically!
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let mgr = SessionManager::new_awaiting_startup(
        Arc::clone(&store),
        factory,
        None,
        "test-host".to_owned(),
    );
    mgr.set_autopilot_config(hespa_proto::AutopilotConfig {
        resume_after_restart: false,
        ..hespa_proto::AutopilotConfig::default()
    });
    let mut bcast = mgr.subscribe();
    mgr.complete_startup();

    // Wait for the queued 'pending' follow-up turn to complete automatically.
    let deadline = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(deadline);
    loop {
        let events = store.replay_events(session_id, 0).unwrap();
        if events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::TurnComplete { .. }))
        {
            break;
        }
        tokio::select! {
            _ = &mut deadline => panic!("timed out waiting for boot pending inbox drain"),
            _ = bcast.recv() => {}
        }
    }
    assert!(store.list_sessions_with_pending_inbox().unwrap().is_empty());

    let events = store.replay_events(session_id, 0).unwrap();
    assert!(events.iter().any(|e| matches!(
        &e.payload,
        EventPayload::SystemNotice { message }
            if message.contains("Daemon restarted while a turn was in progress")
    )));
    let turn_results: Vec<&str> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::TurnComplete {
                result_text: Some(text),
                ..
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(turn_results, vec!["echo:queued follow-up"]);

    let recovered_task = store.get_kanban_task(crashed_task_id).unwrap();
    assert_eq!(recovered_task.status, hespa_proto::KanbanStatus::Blocked);
    assert_eq!(
        recovered_task.last_error.as_deref(),
        Some("Daemon restarted while task was running — reply or resume to continue.")
    );
}

#[tokio::test]
async fn failed_spawn_cleans_up_mcp_token_and_config_file() {
    struct FailingFactory;
    impl EngineFactory for FailingFactory {
        fn spawn<'life0, 'async_trait>(
            &'life0 self,
            _config: LaunchConfig,
        ) -> Pin<
            Box<
                dyn Future<
                        Output = Result<
                            (Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>),
                            EngineError,
                        >,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                Err(EngineError::HealthCheck(
                    "simulated spawn failure".to_owned(),
                ))
            })
        }

        fn check_health<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<EngineHealth, EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Err(EngineError::HealthCheck("nope".to_owned())) })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(FailingFactory),
        None,
        "test-host".to_owned(),
    );
    mgr.set_mcp_url("http://127.0.0.1:7420/mcp".to_owned())
        .await;

    let ws = tmp.path().join("fail-bot");
    let (_bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "failbot".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Fail".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();

    let res = mgr
        .send_message(main.id, Uuid::new_v4(), "hi".to_owned(), InboxMode::Queue)
        .await;
    assert!(res.is_err());

    let prefix = format!("mcp-{}", main.id);
    let leaked: Vec<_> = std::fs::read_dir(store.runtime_dir())
        .map(|dir| {
            dir.filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leaked.is_empty(),
        "temp MCP config file must be deleted on spawn failure"
    );
}

#[tokio::test]
async fn steer_is_queued_for_per_turn_engines_codex_and_gemini() {
    struct GatedHandle {
        sends: Arc<Mutex<Vec<String>>>,
        tx: Mutex<Option<mpsc::Sender<EventPayload>>>,
    }
    impl EngineHandle for GatedHandle {
        fn send_user_message<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _delivery_id: Uuid,
            text: &'life1 str,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let owned = text.to_owned();
            Box::pin(async move {
                self.sends.lock().await.push(owned);
                Ok(())
            })
        }

        fn respond_permission<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _request_id: &'life1 str,
            _behavior: PermissionBehavior,
            _original_input: Value,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn interrupt<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn stop<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.tx.lock().await.take();
                Ok(())
            })
        }

        fn capabilities(&self) -> EngineCapabilities {
            EngineCapabilities {
                supports_streaming: false,
                supports_resume: true,
                supports_interrupt: true,
                supports_interactive_permissions: false,
            }
        }
    }

    struct GatedFactory {
        sends: Arc<Mutex<Vec<String>>>,
        tx_slot: Arc<Mutex<Option<mpsc::Sender<EventPayload>>>>,
    }
    impl EngineFactory for GatedFactory {
        fn spawn<'life0, 'async_trait>(
            &'life0 self,
            _config: LaunchConfig,
        ) -> Pin<
            Box<
                dyn Future<
                        Output = Result<
                            (Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>),
                            EngineError,
                        >,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(16);
                *self.tx_slot.lock().await = Some(tx.clone());
                let handle: Box<dyn EngineHandle> = Box::new(GatedHandle {
                    sends: Arc::clone(&self.sends),
                    tx: Mutex::new(Some(tx)),
                });
                Ok((handle, rx))
            })
        }

        fn check_health<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<EngineHealth, EngineError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                Ok(EngineHealth {
                    binary_path: "codex".to_owned(),
                    version: "test".to_owned(),
                    logged_in: true,
                    auth_method: None,
                    subscription_type: None,
                })
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let sends = Arc::new(Mutex::new(Vec::new()));
    let tx_slot = Arc::new(Mutex::new(None));
    let factory = Arc::new(GatedFactory {
        sends: Arc::clone(&sends),
        tx_slot: Arc::clone(&tx_slot),
    });
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());

    let ws = tmp.path().join("codex-bot");
    let (_bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "codex-steer".to_owned(),
            engine: EngineKind::Codex,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Codex".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })
        .unwrap();

    // Start turn 1 (stays running until we emit TurnComplete).
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "turn-1".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    assert_eq!(*sends.lock().await, vec!["turn-1".to_owned()]);

    // Send InboxMode::Steer while turn 1 is still running on Codex -> MUST be queued, NOT sent mid-flight!
    let steer_delivery = Uuid::new_v4();
    mgr.send_message(
        main.id,
        steer_delivery,
        "steered-2".to_owned(),
        InboxMode::Steer,
    )
    .await
    .unwrap();
    assert_eq!(
        *sends.lock().await,
        vec!["turn-1".to_owned()],
        "Codex must queue InboxMode::Steer instead of cancelling mid-flight"
    );
    // The recorded user message says it was queued, so clients do not claim a steer.
    let queued = store
        .replay_events(main.id, 0)
        .unwrap()
        .into_iter()
        .find_map(|ev| match ev.payload {
            EventPayload::UserMessage {
                delivery_id,
                steered,
                ..
            } if delivery_id == steer_delivery => Some(steered),
            _ => None,
        });
    assert_eq!(queued, Some(false));

    // Complete turn 1 -> pump worker must cleanly dispatch steered-2 next!
    let tx = tx_slot.lock().await.clone().unwrap();
    tx.send(EventPayload::TurnComplete {
        usage: TurnUsage::default(),
        is_error: false,
        result_text: Some("done 1".to_owned()),
    })
    .await
    .unwrap();

    let deadline = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(deadline);
    loop {
        if sends.lock().await.len() == 2 {
            break;
        }
        tokio::select! {
            _ = &mut deadline => panic!("timed out waiting for queued steer turn on Codex"),
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
    }
    assert_eq!(
        *sends.lock().await,
        vec!["turn-1".to_owned(), "steered-2".to_owned()]
    );
}

#[tokio::test]
async fn sandbox_config_and_default_image_propagate_into_launch_config() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let stops = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops,
    });
    let mgr = SessionManager::new(store, factory, None, "test-host".to_owned());
    mgr.set_default_sandbox_image(Some("ubuntu:24.04".to_owned()))
        .await;

    let ws = tmp.path().join("sandbox-bot");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "boxed".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Isolated".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    mgr.set_bot_sandbox(bot.id, SandboxMode::Docker, None, true)
        .await
        .unwrap();

    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "hello".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();

    // Wait for the spawned launch to be recorded.
    let deadline = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(deadline);
    loop {
        if !launches.lock().await.is_empty() {
            break;
        }
        tokio::select! {
            _ = &mut deadline => panic!("timed out waiting for sandboxed LaunchConfig"),
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
    }

    let recorded = launches.lock().await;
    assert_eq!(recorded[0].sandbox, SandboxMode::Docker);
    assert_eq!(recorded[0].sandbox_image.as_deref(), Some("ubuntu:24.04"));
    assert!(recorded[0].sandbox_network_none);
}

#[tokio::test]
async fn harness_note_lists_every_mcp_tool_the_server_exposes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = Arc::new(RecordingFactory {
        launches: Arc::new(Mutex::new(Vec::new())),
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let mgr = SessionManager::new(store, factory, None, "test-host".to_owned());
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "lister".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let note = mgr.build_harness_note(&bot, &main);
    let names = crate::mcp::harness_tool_names();
    assert!(names.len() >= 41, "{names:?}");
    for name in &names {
        assert!(
            note.contains(&format!("`{name}`")),
            "harness note misses `{name}`"
        );
    }
    // The list is exactly the server's tool list, in order, and nothing else.
    let listed = format!(
        "Hespa MCP tools ({}) are available when needed.",
        names
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert!(note.contains(&listed));
}

#[tokio::test]
async fn build_harness_note_includes_memory_instructions_and_bounded_active_snapshot() {
    use hespa_proto::EpistemicState;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = Arc::new(RecordingFactory {
        launches: Arc::new(Mutex::new(Vec::new())),
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let mgr = SessionManager::new(store, factory, None, "test-host".to_owned());

    let ws_a = tmp.path().join("bot-a");
    let (bot_a, main_a) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "alpha".to_owned(),
            engine: EngineKind::Antigravity,
            workspace_path: ws_a.to_string_lossy().into_owned(),
            persona: "Helper".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    let ws_b = tmp.path().join("bot-b");
    let (bot_b, _) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "beta".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws_b.to_string_lossy().into_owned(),
            persona: "Other".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // 1. With no memories stored yet: habit instructions are present, snapshot block omitted.
    let empty_note = mgr.build_harness_note(&bot_a, &main_a);
    assert!(empty_note.contains("memory_remember"));
    assert!(empty_note.contains("memory_recall"));
    assert!(empty_note.contains("Cognitive Memory:"));
    assert!(!empty_note.contains("[Active Memory]"));

    // 2. Seed global fact, bot_a facts, an invalidated fact, and bot_b's private fact.
    mgr.remember_memory(&RememberFactSpec {
        bot_id: None,
        subject: "user".to_owned(),
        predicate: "prefers_editor".to_owned(),
        object: "Neovim".to_owned(),
        valid_from: None,
        source_session_id: None,
        source_seq: None,
        epistemic: EpistemicState::Confirmed,
        base_salience: Some(2.0),
    })
    .unwrap();
    mgr.remember_memory(&RememberFactSpec {
        bot_id: Some(bot_a.id),
        subject: "project".to_owned(),
        predicate: "lint_rule".to_owned(),
        object: "zero clippy warnings".to_owned(),
        valid_from: None,
        source_session_id: None,
        source_seq: None,
        epistemic: EpistemicState::Inferred,
        base_salience: Some(1.0),
    })
    .unwrap();
    let inv = mgr
        .remember_memory(&RememberFactSpec {
            bot_id: Some(bot_a.id),
            subject: "project".to_owned(),
            predicate: "old_tool".to_owned(),
            object: "deprecated-runner".to_owned(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Confirmed,
            base_salience: Some(4.0),
        })
        .unwrap();
    mgr.invalidate_memory(inv.fact.id, Some("replaced"))
        .unwrap();
    mgr.remember_memory(&RememberFactSpec {
        bot_id: Some(bot_b.id),
        subject: "beta".to_owned(),
        predicate: "private_note".to_owned(),
        object: "must-not-leak".to_owned(),
        valid_from: None,
        source_session_id: None,
        source_seq: None,
        epistemic: EpistemicState::Confirmed,
        base_salience: Some(5.0),
    })
    .unwrap();

    let populated_note = mgr.build_harness_note(&bot_a, &main_a);
    assert!(populated_note.contains("\n\n[Active Memory]\n"));
    assert!(populated_note.contains("- user prefers_editor: Neovim"));
    assert!(populated_note.contains("- project lint_rule: zero clippy warnings"));
    assert!(!populated_note.contains("deprecated-runner"));
    assert!(!populated_note.contains("must-not-leak"));

    // 3. Verify strict <= 1500-byte UTF-8-safe bounding even with long multi-byte Unicode facts.
    let huge_unicode = "🚀日本語テスト—".repeat(80);
    for idx in 0..15 {
        mgr.remember_memory(&RememberFactSpec {
            bot_id: Some(bot_a.id),
            subject: format!("topic-{idx}"),
            predicate: "notes".to_owned(),
            object: huge_unicode.clone(),
            valid_from: None,
            source_session_id: None,
            source_seq: None,
            epistemic: EpistemicState::Inferred,
            base_salience: Some(3.0),
        })
        .unwrap();
    }
    let bounded_note = mgr.build_harness_note(&bot_a, &main_a);
    let idx = bounded_note
        .find("\n\n[Active Memory]")
        .expect("expected active memory block");
    let snapshot_block = &bounded_note[idx..];
    assert!(
        snapshot_block.len() <= ACTIVE_MEMORY_SNAPSHOT_MAX_BYTES,
        "snapshot block exceeded {} bytes: {}",
        ACTIVE_MEMORY_SNAPSHOT_MAX_BYTES,
        snapshot_block.len()
    );
    // Ensure valid UTF-8 and non-empty bullet line inside snapshot.
    assert!(snapshot_block.contains("\n- "));
}

#[tokio::test]
async fn update_bot_engine_switch_resets_session_context_and_clears_stale_model() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let stops = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::clone(&stops),
    });
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());
    let mut bcast = mgr.subscribe();

    let ws = tmp.path().join("switch-bot");
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "switcher".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Engine switcher".to_owned(),
            model: Some("opus".to_owned()),
            effort: ReasoningEffort::High,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let thread = mgr.create_thread(bot.id, "Side thread").unwrap();

    // Start turn 1 on main so a warm process is running/cached and engine_started = 1.
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "hello claude".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    wait_until_turn_complete(&mut bcast).await;
    assert!(store.is_engine_started(main.id).unwrap());

    // Seed native-session sidecars for both sessions.
    std::fs::create_dir_all(store.runtime_dir()).unwrap();
    let main_sidecar = store
        .runtime_dir()
        .join(format!("native-session-{}.txt", main.engine_session_id));
    let thread_sidecar = store
        .runtime_dir()
        .join(format!("native-session-{}.txt", thread.engine_session_id));
    std::fs::write(&main_sidecar, "claude-native-1").unwrap();
    std::fs::write(&thread_sidecar, "claude-native-2").unwrap();

    let mut switch_rx = mgr.subscribe();

    // Switch engine ClaudeCode -> Antigravity without explicitly specifying a model.
    let updated = mgr
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                engine: Some(EngineKind::Antigravity),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.engine, EngineKind::Antigravity);
    assert_eq!(
        updated.model, None,
        "stale previous-engine model should reset to default"
    );
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(!main_sidecar.exists());
    assert!(!thread_sidecar.exists());
    assert!(ws.join("AGENTS.md").exists());

    let main_after = store.get_session(main.id).unwrap();
    let thread_after = store.get_session(thread.id).unwrap();
    assert_ne!(main_after.engine_session_id, main.engine_session_id);
    assert_ne!(thread_after.engine_session_id, thread.engine_session_id);
    assert!(!store.is_engine_started(main.id).unwrap());
    assert!(!store.is_engine_started(thread.id).unwrap());

    // Verify SessionUpdated broadcasts were emitted for both sessions.
    let mut updated_ids = HashSet::new();
    while let Ok(msg) = switch_rx.try_recv() {
        if let DaemonBroadcast::SessionUpdated(s) = msg {
            updated_ids.insert((s.id, s.engine_session_id));
        }
    }
    assert!(updated_ids.contains(&(main.id, main_after.engine_session_id)));
    assert!(updated_ids.contains(&(thread.id, thread_after.engine_session_id)));

    // Switching engine WITH an explicit model preserves the explicitly supplied model.
    let explicit = mgr
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                engine: Some(EngineKind::Gemini),
                model: Some(Some("gemini-2.5-pro".to_owned())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(explicit.engine, EngineKind::Gemini);
    assert_eq!(explicit.model.as_deref(), Some("gemini-2.5-pro"));
    let main_after_gemini = store.get_session(main.id).unwrap();
    assert_ne!(
        main_after_gemini.engine_session_id,
        main_after.engine_session_id
    );
    assert!(!store.is_engine_started(main.id).unwrap());

    // Next turn launches fresh (resume = false) on the new engine and model.
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "hello gemini".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    wait_until_turn_complete(&mut bcast).await;

    let recorded = launches.lock().await;
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[1].engine, EngineKind::Gemini);
    assert!(!recorded[1].resume);
    assert_eq!(
        recorded[1].engine_session_id,
        main_after_gemini.engine_session_id
    );
    assert_eq!(recorded[1].model.as_deref(), Some("gemini-2.5-pro"));
}

#[tokio::test]
async fn clear_session_rotates_engine_session_id_and_emits_system_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let stops = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::clone(&stops),
    });
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());
    let mut bcast = mgr.subscribe();

    let ws = tmp.path().join("clear-bot");
    let (_bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "clearer".to_owned(),
            engine: EngineKind::Antigravity,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Clean slate".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // Turn 1 spawns a warm process and marks engine_started = 1.
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "before clear".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    wait_until_turn_complete(&mut bcast).await;
    assert!(store.is_engine_started(main.id).unwrap());

    std::fs::create_dir_all(store.runtime_dir()).unwrap();
    let sidecar = store
        .runtime_dir()
        .join(format!("native-session-{}.txt", main.engine_session_id));
    std::fs::write(&sidecar, "agy-conv-123").unwrap();

    let mut clear_rx = mgr.subscribe();
    let cleared = mgr.clear_session(main.id).await.unwrap();
    assert_ne!(cleared.engine_session_id, main.engine_session_id);
    assert!(!store.is_engine_started(main.id).unwrap());
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(!sidecar.exists());

    // Verify durable SystemNotice in timeline.
    let events = store.replay_events(main.id, 0).unwrap();
    let expected_notice = "Context cleared — next message starts a fresh session.";
    assert!(events.iter().any(|ev| matches!(
        &ev.payload,
        EventPayload::SystemNotice { message } if message == expected_notice
    )));

    // Verify both Event(SystemNotice) and SessionUpdated were broadcast.
    let mut saw_notice = false;
    let mut saw_session_updated = false;
    while let Ok(msg) = clear_rx.try_recv() {
        match msg {
            DaemonBroadcast::Event(ev)
                if ev.session_id == main.id
                    && matches!(
                        &ev.payload,
                        EventPayload::SystemNotice { message } if message == expected_notice
                    ) =>
            {
                saw_notice = true;
            }
            DaemonBroadcast::SessionUpdated(s)
                if s.id == main.id && s.engine_session_id == cleared.engine_session_id =>
            {
                saw_session_updated = true;
            }
            _ => {}
        }
    }
    assert!(saw_notice, "expected SystemNotice broadcast on /clear");
    assert!(
        saw_session_updated,
        "expected SessionUpdated broadcast on /clear"
    );

    // Next turn starts fresh (resume = false) with the rotated engine_session_id.
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "after clear".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    wait_until_turn_complete(&mut bcast).await;

    let recorded = launches.lock().await;
    assert_eq!(recorded.len(), 2);
    assert!(!recorded[1].resume);
    assert_eq!(recorded[1].engine_session_id, cleared.engine_session_id);
}

#[tokio::test]
async fn reply_kanban_task_unblocks_clears_error_and_delivers_to_session() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());
    let mut bcast = mgr.subscribe();

    let ws = tmp.path().join("kanban-reply-bot");
    let (bot, _main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "kanbanbot".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Kanban coder".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    let thread = mgr.create_thread(bot.id, "kanban: Auth fix").unwrap();
    let task = mgr
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: Some("default".to_owned()),
            title: "Auth fix".to_owned(),
            body: "Decide OAuth strategy".to_owned(),
            assignee_bot_id: Some(bot.id),
            reviewer_bot_id: None,
            workspace_mode: hespa_proto::KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    mgr.set_kanban_runtime_state(
        task.id,
        hespa_proto::KanbanStatus::Blocked,
        Some(thread.id),
        None,
        &[],
        1,
        Some("Need human decision on OAuth"),
    )
    .unwrap();

    // Empty/whitespace reply must be rejected cleanly.
    let empty_err = mgr
        .reply_kanban_task(task.id, "   ", true)
        .await
        .unwrap_err();
    assert!(matches!(
        empty_err,
        ManagerError::Db(DbError::InvalidInput(_))
    ));

    let mut watch_rx = mgr.subscribe();
    let (updated, comments) = mgr
        .reply_kanban_task(task.id, "Use OAuth2 PKCE flow.", true)
        .await
        .unwrap();

    assert_eq!(updated.status, hespa_proto::KanbanStatus::Running);
    assert!(updated.last_error.is_none());
    assert_eq!(updated.session_id, Some(thread.id));
    assert!(
        comments
            .iter()
            .any(|c| { c.author == "human" && c.body == "Use OAuth2 PKCE flow." })
    );

    // Verify KanbanTaskUpdated was broadcast with cleared last_error.
    let mut saw_kanban_update = false;
    while let Ok(msg) = watch_rx.try_recv() {
        if let DaemonBroadcast::KanbanTaskUpdated(t) = msg
            && t.id == task.id
            && t.status == hespa_proto::KanbanStatus::Running
            && t.last_error.is_none()
        {
            saw_kanban_update = true;
        }
    }
    assert!(saw_kanban_update, "expected KanbanTaskUpdated broadcast");

    // Verify the decision was delivered into the task's session and completed a turn.
    wait_until_turn_complete(&mut bcast).await;
    let events = store.replay_events(thread.id, 0).unwrap();
    assert!(events.iter().any(|ev| matches!(
        &ev.payload,
        EventPayload::UserMessage { text, .. }
            if text.contains("[Human decision on Kanban task `Auth fix`]")
                && text.contains("Use OAuth2 PKCE flow.")
    )));
}

#[tokio::test]
async fn interrupt_clears_phantom_running_state_without_warm_process() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());
    let mut bcast = mgr.subscribe();

    let ws = tmp.path().join("phantom-bot");
    let (_bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "phantom".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Phantom test".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();

    // Simulate a phantom 'running' session with a stranded 'running' inbox row and a
    // queued 'pending' follow-up message, with NO warm process present.
    let stale_item = store
        .enqueue_inbox(
            main.id,
            Uuid::new_v4(),
            "wedged phantom turn",
            InboxMode::Queue,
            &[],
        )
        .unwrap()
        .unwrap();
    let claimed = store.claim_next_inbox(main.id).unwrap().unwrap();
    assert_eq!(claimed.id, stale_item.id);
    store
        .enqueue_inbox(
            main.id,
            Uuid::new_v4(),
            "are you stuck?",
            InboxMode::Queue,
            &[],
        )
        .unwrap()
        .unwrap();
    store
        .update_session_status(main.id, SessionStatus::Running)
        .unwrap();

    let mut interrupt_rx = mgr.subscribe();
    mgr.interrupt(main.id).await.unwrap();

    // Verify SessionUpdated(Idle) and SystemNotice were broadcast.
    let mut saw_idle = false;
    let mut saw_notice = false;
    while let Ok(msg) = interrupt_rx.try_recv() {
        match msg {
            DaemonBroadcast::SessionUpdated(s)
                if s.id == main.id && s.status == SessionStatus::Idle =>
            {
                saw_idle = true;
            }
            DaemonBroadcast::Event(ev)
                if ev.session_id == main.id
                    && matches!(
                        &ev.payload,
                        EventPayload::SystemNotice { message }
                            if message == "Cleared stale running state."
                    ) =>
            {
                saw_notice = true;
            }
            _ => {}
        }
    }
    assert!(saw_idle, "expected SessionUpdated(Idle) broadcast");
    assert!(saw_notice, "expected Cleared stale running state notice");

    // Verify the stranded 'pending' follow-up message automatically pumped and completed!
    wait_until_turn_complete(&mut bcast).await;
    assert!(store.list_sessions_with_pending_inbox().unwrap().is_empty());

    let events = store.replay_events(main.id, 0).unwrap();
    assert!(events.iter().any(|ev| matches!(
        &ev.payload,
        EventPayload::SystemNotice { message } if message == "Cleared stale running state."
    )));
    assert!(events.iter().any(|ev| matches!(
        &ev.payload,
        EventPayload::TurnComplete {
            result_text: Some(text),
            ..
        } if text == "echo:are you stuck?"
    )));
}

async fn replay_manager(
    jsonl: &str,
) -> (
    tempfile::TempDir,
    Arc<Store>,
    Arc<SessionManager>,
    broadcast::Receiver<DaemonBroadcast>,
    Session,
) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = Arc::new(hespa_engine::replay::ReplayEngineFactory::from_jsonl(jsonl));
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());
    let bcast = mgr.subscribe();
    let ws = tmp.path().join("replay-bot");
    let (_bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "replayer".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: "Test".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    (tmp, store, mgr, bcast, main)
}

/// Collects broadcasts until `turns` TurnCompletes were seen and the session reported
/// its final status after the last one.
async fn collect_until_turns_done(
    bcast: &mut broadcast::Receiver<DaemonBroadcast>,
    session_id: Uuid,
    turns: usize,
) -> (Vec<SessionStatus>, Vec<SessionEvent>) {
    let mut statuses = Vec::new();
    let mut events = Vec::new();
    let mut completes = 0;
    let deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("timed out; statuses={statuses:?} events={events:?}"),
            msg = bcast.recv() => match msg {
                Ok(DaemonBroadcast::Event(ev)) if ev.session_id == session_id => {
                    if matches!(ev.payload, EventPayload::TurnComplete { .. }) {
                        completes += 1;
                    }
                    events.push(ev);
                }
                Ok(DaemonBroadcast::SessionUpdated(sess)) if sess.id == session_id => {
                    statuses.push(sess.status);
                    if completes == turns && sess.status == SessionStatus::Idle {
                        return (statuses, events);
                    }
                }
                Ok(_) => {}
                Err(err) => panic!("broadcast closed: {err}"),
            },
        }
    }
}

#[tokio::test]
async fn self_started_engine_turn_switches_session_running_then_idle() {
    let (_tmp, store, mgr, mut bcast, main) = replay_manager(include_str!(
        "../../../hespa-engine/tests/fixtures/claude_2_1_340_self_started_turn.jsonl"
    ))
    .await;

    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "start it".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    let (statuses, events) = collect_until_turns_done(&mut bcast, main.id, 2).await;

    let mut transitions = statuses.clone();
    transitions.dedup();
    assert_eq!(
        transitions,
        [
            SessionStatus::Running,
            SessionStatus::Idle,
            SessionStatus::Running,
            SessionStatus::Idle
        ],
        "raw statuses: {statuses:?}"
    );
    // The second turn was opened by the engine itself (its own `system/init`).
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::SessionInit { .. }))
            .count(),
        2
    );

    assert!(!mgr.is_session_running(main.id).await);
    assert_eq!(
        store.get_session(main.id).unwrap().status,
        SessionStatus::Idle
    );
    {
        let guard = mgr.warm.lock().await;
        let proc = guard.get(&main.id).unwrap();
        assert!(!proc.running);
        assert_eq!(proc.background_tasks, 0);
    }
    assert!(!mgr.active_turn_text.lock().await.contains_key(&main.id));

    // Task lifecycle events are durable; background task snapshots are broadcast only.
    let persisted = store.replay_events(main.id, 0).unwrap();
    assert!(persisted.iter().any(|e| matches!(
        &e.payload,
        EventPayload::TaskStarted { task_id, .. } if task_id == "b9ji6w5h2"
    )));
    assert!(persisted.iter().any(|e| matches!(
        &e.payload,
        EventPayload::TaskFinished { task_id, .. } if task_id == "b9ji6w5h2"
    )));
    assert!(
        !persisted
            .iter()
            .any(|e| matches!(e.payload, EventPayload::BackgroundTasksChanged { .. }))
    );
    assert!(events.iter().any(
            |e| e.seq == 0 && matches!(e.payload, EventPayload::BackgroundTasksChanged { .. })
        ));
    assert_eq!(
        persisted
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::TurnComplete { .. }))
            .count(),
        2
    );
}

/// Codex reports the command of an interrupted turn when it finally exits, an ACP agent
/// re-sends a cancelled call: those late tool events must not leave the session stuck in a
/// "self-started" turn that never completes (queued messages would never run).
#[tokio::test]
async fn late_tool_events_after_an_interrupted_turn_do_not_open_a_turn() {
    let (_tmp, store, mgr, _bcast, main) = replay_manager("").await;
    let bot_id = main.bot_id;
    mgr.warm.lock().await.insert(
        main.id,
        WarmProcess {
            handle: Arc::new(RecordingHandle {
                tx: Mutex::new(None),
                stops: Arc::new(AtomicUsize::new(0)),
            }),
            last_activity: Instant::now(),
            running: true,
            background_tasks: 0,
            turn_output_seen: false,
            turn_saw_task_finish: false,
            known_tool_ids: Default::default(),
            open_tool_names: Default::default(),
            active_inbox_id: None,
            steered_inbox_ids: Vec::new(),
            tool_hooks: None,
            restart_when_idle: false,
            mcp_config_path: None,
            permissions: PermissionMode::BypassPermissions,
        },
    );
    let call = |id: &str| EventPayload::ToolCall {
        tool_use_id: id.to_owned(),
        tool_name: "command_execution".to_owned(),
        input: serde_json::json!({ "command": "sleep 97" }),
    };
    // The interrupted turn: a command starts, the turn ends.
    mgr.handle_engine_event(main.id, bot_id, call("cmd_1"))
        .await;
    mgr.handle_engine_event(
        main.id,
        bot_id,
        EventPayload::TurnComplete {
            usage: TurnUsage::default(),
            is_error: true,
            result_text: Some("Interrupted".to_owned()),
        },
    )
    .await;
    assert!(!mgr.is_session_running(main.id).await);

    // Late reports of that command never open a turn.
    for payload in [
        EventPayload::ToolResult {
            tool_use_id: "cmd_1".to_owned(),
            content: String::new(),
            is_error: false,
        },
        call("cmd_1"),
    ] {
        mgr.handle_engine_event(main.id, bot_id, payload).await;
        assert!(!mgr.is_session_running(main.id).await);
        assert_ne!(
            store.get_session(main.id).unwrap().status,
            SessionStatus::Running
        );
    }

    // A new tool call still counts as a turn the engine started on its own.
    mgr.handle_engine_event(main.id, bot_id, call("cmd_2"))
        .await;
    assert!(mgr.is_session_running(main.id).await);
}

#[tokio::test]
async fn queued_message_waits_for_self_started_turn() {
    let (_tmp, store, mgr, _bcast, main) = replay_manager("").await;
    let bot_id = main.bot_id;
    mgr.warm.lock().await.insert(
        main.id,
        WarmProcess {
            handle: Arc::new(RecordingHandle {
                tx: Mutex::new(None),
                stops: Arc::new(AtomicUsize::new(0)),
            }),
            last_activity: Instant::now(),
            running: false,
            background_tasks: 0,
            turn_output_seen: false,
            turn_saw_task_finish: false,
            known_tool_ids: Default::default(),
            open_tool_names: Default::default(),
            active_inbox_id: None,
            steered_inbox_ids: Vec::new(),
            tool_hooks: None,
            restart_when_idle: false,
            mcp_config_path: None,
            permissions: PermissionMode::BypassPermissions,
        },
    );

    // Between turns, task bookkeeping never opens a turn...
    for payload in [
        EventPayload::TaskFinished {
            task_id: "t1".to_owned(),
            tool_use_id: None,
            status: "completed".to_owned(),
            summary: "done".to_owned(),
            output_file: None,
            usage: Default::default(),
        },
        EventPayload::BackgroundTasksChanged {
            active_count: 0,
            tasks: Vec::new(),
        },
        EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(EventPayload::AssistantText {
                text: "late subagent text".to_owned(),
                thinking_duration_ms: None,
            }),
        },
    ] {
        mgr.handle_engine_event(main.id, bot_id, payload).await;
    }
    assert!(!mgr.is_session_running(main.id).await);
    assert_ne!(
        store.get_session(main.id).unwrap().status,
        SessionStatus::Running
    );

    // ...but main-thread output does, and blocks the inbox pump until TurnComplete.
    mgr.handle_engine_event(
        main.id,
        bot_id,
        EventPayload::AssistantText {
            text: "self-started reply".to_owned(),
            thinking_duration_ms: None,
        },
    )
    .await;
    assert!(mgr.is_session_running(main.id).await);
    assert_eq!(
        store.get_session(main.id).unwrap().status,
        SessionStatus::Running
    );
    assert_eq!(
        mgr.active_turn_text.lock().await.get(&main.id).cloned(),
        Some(vec!["self-started reply".to_owned()])
    );
    mgr.pump_inbox_exclusive(main.id).await.unwrap();
    assert!(
        mgr.warm
            .lock()
            .await
            .get(&main.id)
            .is_some_and(|p| p.active_inbox_id.is_none()),
        "pump must not dispatch while a self-started turn runs"
    );

    mgr.handle_engine_event(
        main.id,
        bot_id,
        EventPayload::TurnComplete {
            usage: TurnUsage::default(),
            is_error: false,
            result_text: Some("self-started reply".to_owned()),
        },
    )
    .await;
    assert!(!mgr.is_session_running(main.id).await);
    assert_eq!(
        store.get_session(main.id).unwrap().status,
        SessionStatus::Idle
    );
}

#[tokio::test]
async fn subagent_activity_never_contributes_to_turn_or_room_reply_text() {
    let (_tmp, store, mgr, _bcast, main) = replay_manager(include_str!(
        "../../../hespa-engine/tests/fixtures/claude_2_1_340_subagent_background.jsonl"
    ))
    .await;
    let bot_id = main.bot_id;
    mgr.active_turn_text
        .lock()
        .await
        .insert(main.id, Vec::new());
    mgr.active_room_turns.lock().await.insert(
        main.id,
        ActiveRoomTurn {
            room_id: Uuid::new_v4(),
            bot_id,
            bot_name: "replayer".to_owned(),
            collected_text: Vec::new(),
        },
    );

    for payload in [
        EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(EventPayload::AssistantText {
                text: "subagent finding".to_owned(),
                thinking_duration_ms: None,
            }),
        },
        EventPayload::AssistantText {
            text: "main answer".to_owned(),
            thinking_duration_ms: None,
        },
    ] {
        mgr.handle_engine_event(main.id, bot_id, payload).await;
    }

    assert_eq!(
        mgr.active_turn_text.lock().await.get(&main.id).cloned(),
        Some(vec!["main answer".to_owned()])
    );
    assert_eq!(
        mgr.active_room_turns
            .lock()
            .await
            .get(&main.id)
            .map(|t| t.collected_text.clone()),
        Some(vec!["main answer".to_owned()])
    );
    // Subagent steps are still persisted for the timeline.
    assert!(
        store
            .replay_events(main.id, 0)
            .unwrap()
            .iter()
            .any(|e| matches!(e.payload, EventPayload::SubagentActivity { .. }))
    );
}

#[tokio::test]
async fn replayed_background_subagent_turn_keeps_subagent_text_out_of_reply() {
    let (_tmp, store, mgr, mut bcast, main) = replay_manager(include_str!(
        "../../../hespa-engine/tests/fixtures/claude_2_1_340_subagent_background.jsonl"
    ))
    .await;
    mgr.send_message(main.id, Uuid::new_v4(), "go".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    let (_statuses, events) = collect_until_turns_done(&mut bcast, main.id, 1).await;

    // Ephemeral progress is broadcast but never persisted.
    assert!(
        events
            .iter()
            .any(|e| e.seq == 0 && matches!(e.payload, EventPayload::TaskProgress { .. }))
    );
    let persisted = store.replay_events(main.id, 0).unwrap();
    assert!(
        !persisted
            .iter()
            .any(|e| matches!(e.payload, EventPayload::TaskProgress { .. }))
    );
    assert_eq!(
        persisted
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::TaskStarted { .. }))
            .count(),
        4
    );
    assert!(
        persisted
            .iter()
            .any(|e| matches!(e.payload, EventPayload::SubagentActivity { .. }))
    );
    // No top-level event carries the subagent's answer.
    assert!(!persisted.iter().any(|e| matches!(
        &e.payload,
        EventPayload::AssistantText { text, .. } if text.starts_with("`a.txt` contains")
    )));
    assert_eq!(
        mgr.warm
            .lock()
            .await
            .get(&main.id)
            .map(|p| p.background_tasks),
        Some(0)
    );
}

#[tokio::test]
async fn tool_result_images_are_stored_registered_and_never_persisted_as_base64() {
    let (tmp, store, mgr, mut bcast, main) = replay_manager(include_str!(
        "../../../hespa-engine/tests/fixtures/claude_2_1_340_image_tool_result.jsonl"
    ))
    .await;
    mgr.send_message(main.id, Uuid::new_v4(), "look".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    let (_, events) = collect_until_turns_done(&mut bcast, main.id, 1).await;
    let (file, data, dims) = events
        .iter()
        .find_map(|e| match &e.payload {
            EventPayload::ToolImage {
                file,
                data_base64,
                width,
                height,
                ..
            } => Some((file.clone(), data_base64.clone(), (*width, *height))),
            _ => None,
        })
        .expect("ToolImage broadcast");
    assert!(data.is_none());
    assert_eq!(dims, (Some(4), Some(3)));
    let file = file.expect("stored image");
    assert_eq!(file.kind, hespa_proto::DeliverableKind::Image);
    assert_eq!(file.mime_type, "image/png");
    assert!(std::fs::read(&file.path).unwrap().starts_with(b"\x89PNG"));
    let images_root = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join(crate::tool_images::TOOL_IMAGES_DIR);
    assert!(Path::new(&file.path).starts_with(&images_root));
    assert_eq!(mgr.get_deliverable(&file.id).unwrap().path, file.path);

    // Persisted history keeps the reference but never the base64 payload.
    let persisted = store.replay_events(main.id, 0).unwrap();
    assert!(
        persisted
            .iter()
            .any(|e| matches!(e.payload, EventPayload::ToolImage { file: Some(_), .. }))
    );
    let json = serde_json::to_string(&persisted).unwrap();
    assert!(!json.contains("iVBORw0KGgo"));
    assert!(!json.contains("data_base64"));
}

/// Lines of the self-started fixture up to and including the first `result`: the turn
/// ends while its background shell `b9ji6w5h2` is still running.
fn first_turn_with_running_background_task() -> String {
    include_str!("../../../hespa-engine/tests/fixtures/claude_2_1_340_self_started_turn.jsonl")
        .lines()
        .scan(false, |done, line| {
            if *done {
                return None;
            }
            *done = line.contains(r#""type":"result""#);
            Some(format!("{line}\n"))
        })
        .collect()
}

/// Simulates an idle reap / restart: removes and stops the warm process, then waits for
/// the reader loop's final `Idle` status broadcast. `turns_done` is the number of
/// completed turns, used to skip the last turn's own trailing status broadcasts.
async fn stop_warm_process_and_wait(
    mgr: &Arc<SessionManager>,
    bcast: &mut broadcast::Receiver<DaemonBroadcast>,
    session_id: Uuid,
    turns_done: u32,
) -> Vec<SessionEvent> {
    // The final status broadcast of a turn is its unread-count bump.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(DaemonBroadcast::SessionUpdated(s)) = bcast.recv().await
                && s.id == session_id
                && s.unread_count == turns_done
            {
                return;
            }
        }
    })
    .await
    .unwrap();
    while bcast.try_recv().is_ok() {}

    let handle = mgr
        .warm
        .lock()
        .await
        .remove(&session_id)
        .map(|p| p.handle)
        .unwrap();
    handle.stop().await.unwrap();
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match bcast.recv().await {
                Ok(DaemonBroadcast::Event(ev)) if ev.session_id == session_id => {
                    events.push(ev);
                }
                Ok(DaemonBroadcast::SessionUpdated(s))
                    if s.id == session_id && s.status == SessionStatus::Idle =>
                {
                    return;
                }
                Ok(_) => {}
                Err(err) => panic!("broadcast closed: {err}"),
            }
        }
    })
    .await
    .unwrap();
    events
}

#[tokio::test]
async fn engine_exit_closes_running_tasks_as_lost_and_clears_snapshot() {
    let (_tmp, store, mgr, mut bcast, main) =
        replay_manager(&first_turn_with_running_background_task()).await;
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "start".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    collect_until_turns_done(&mut bcast, main.id, 1).await;

    // The latest snapshot is kept for new subscribers.
    assert!(matches!(
        mgr.background_tasks_snapshot(main.id).await,
        EventPayload::BackgroundTasksChanged { active_count: 1, ref tasks }
            if tasks.len() == 1 && tasks[0].task_id == "b9ji6w5h2"
    ));

    let events = stop_warm_process_and_wait(&mgr, &mut bcast, main.id, 1).await;

    // One durable `lost` finish for the orphaned shell, then an empty snapshot.
    let lost: Vec<&SessionEvent> = events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::TaskFinished { .. }))
        .collect();
    assert_eq!(lost.len(), 1, "{events:?}");
    assert!(lost[0].seq > 0);
    assert!(matches!(
        &lost[0].payload,
        EventPayload::TaskFinished { task_id, tool_use_id: Some(tool), status, summary, .. }
            if task_id == "b9ji6w5h2"
                && tool == "toolu_0154TKiMiMC7scNUMv6EUZdk"
                && status == "lost"
                && summary == "Engine process ended before the task finished"
    ));
    let lost_pos = events.iter().position(|e| e.seq == lost[0].seq).unwrap();
    assert!(matches!(
        events.get(lost_pos + 1),
        Some(SessionEvent { seq: 0, payload: EventPayload::BackgroundTasksChanged { active_count: 0, tasks }, .. })
            if tasks.is_empty()
    ));
    assert_eq!(
        mgr.background_tasks_snapshot(main.id).await,
        EventPayload::BackgroundTasksChanged {
            active_count: 0,
            tasks: Vec::new()
        }
    );
    assert_eq!(
        store
            .replay_events(main.id, 0)
            .unwrap()
            .iter()
            .filter(|e| matches!(
                &e.payload,
                EventPayload::TaskFinished { status, .. } if status == "lost"
            ))
            .count(),
        1
    );
}

#[tokio::test]
async fn engine_exit_after_all_tasks_finished_emits_no_lost_tasks() {
    let (_tmp, store, mgr, mut bcast, main) = replay_manager(include_str!(
        "../../../hespa-engine/tests/fixtures/claude_2_1_340_self_started_turn.jsonl"
    ))
    .await;
    mgr.send_message(
        main.id,
        Uuid::new_v4(),
        "start".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    collect_until_turns_done(&mut bcast, main.id, 2).await;

    let events = stop_warm_process_and_wait(&mgr, &mut bcast, main.id, 2).await;
    assert!(
        !events.iter().any(|e| matches!(
            e.payload,
            EventPayload::TaskFinished { .. } | EventPayload::BackgroundTasksChanged { .. }
        )),
        "{events:?}"
    );
    let finishes = store
        .replay_events(main.id, 0)
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.payload, EventPayload::TaskFinished { .. }))
        .count();
    assert_eq!(finishes, 1, "only the engine's own TaskFinished");
}

/// Recorded shape of a resumed Claude Code process whose previous process died with a
/// running background shell: the stale task report and an empty `result` arrive before
/// the real answer to the dispatched message.
const RESUMED_STALE_TASK_TURN: &str = concat!(
    r#"{"type":"system","subtype":"init","cwd":"/tmp/hespa-fixture","session_id":"00000000-0000-0000-0000-000000000020","tools":["Bash"],"mcp_servers":[],"model":"claude-haiku-5-5","permissionMode":"bypassPermissions","apiKeySource":"none","claude_code_version":"2.1.340"}"#,
    "\n",
    r#"{"type":"system","subtype":"task_notification","task_id":"bstale01","tool_use_id":"toolu_stale","status":"stopped","summary":"Background shell command didn't finish before the previous session ended","session_id":"00000000-0000-0000-0000-000000000020"}"#,
    "\n",
    r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":12,"result":"","session_id":"00000000-0000-0000-0000-000000000020","total_cost_usd":0.0,"usage":{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}"#,
    "\n",
    r#"{"type":"assistant","message":{"id":"msg_pong","role":"assistant","content":[{"type":"text","text":"pong"}],"model":"claude-haiku-5-5","usage":{"input_tokens":2,"output_tokens":4}},"parent_tool_use_id":null,"session_id":"00000000-0000-0000-0000-000000000020"}"#,
    "\n",
    r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":1200,"result":"pong","session_id":"00000000-0000-0000-0000-000000000020","total_cost_usd":0.007,"usage":{"input_tokens":2,"output_tokens":4,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}"#,
    "\n",
);

#[tokio::test]
async fn empty_result_closing_stale_task_report_does_not_end_dispatched_turn() {
    let (_tmp, _store, mgr, mut bcast, main) = replay_manager(RESUMED_STALE_TASK_TURN).await;

    mgr.send_message(main.id, Uuid::new_v4(), "ping".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    let (statuses, events) = collect_until_turns_done(&mut bcast, main.id, 1).await;

    let mut transitions = statuses.clone();
    transitions.dedup();
    assert_eq!(
        transitions,
        [SessionStatus::Running, SessionStatus::Idle],
        "raw statuses: {statuses:?}"
    );
    let completes: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::TurnComplete { result_text, .. } => Some(result_text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(completes, [Some("pong".to_owned())]);
    // The stale report itself stays visible.
    assert!(events.iter().any(|e| matches!(
            &e.payload,
            EventPayload::TaskFinished { task_id, status, .. } if task_id == "bstale01" && status == "stopped"
        )));
}

#[tokio::test]
async fn engine_report_for_task_already_closed_as_lost_is_not_duplicated() {
    let (_tmp, store, mgr, _bcast, main) = replay_manager(RESUMED_STALE_TASK_TURN).await;
    let bot_id = main.bot_id;
    mgr.lost_tasks
        .lock()
        .await
        .entry(main.id)
        .or_default()
        .insert("bstale01".to_owned());

    let finished = |task_id: &str| EventPayload::TaskFinished {
        task_id: task_id.to_owned(),
        tool_use_id: None,
        status: "stopped".to_owned(),
        summary: "Background shell command didn't finish before the previous session ended"
            .to_owned(),
        output_file: None,
        usage: hespa_proto::TaskUsage::default(),
    };
    mgr.handle_engine_event(main.id, bot_id, finished("bstale01"))
        .await;
    mgr.handle_engine_event(main.id, bot_id, finished("bother02"))
        .await;

    let recorded: Vec<String> = store
        .replay_events(main.id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.payload {
            EventPayload::TaskFinished { task_id, .. } => Some(task_id),
            _ => None,
        })
        .collect();
    assert_eq!(recorded, ["bother02"]);
    assert!(!mgr.lost_tasks.lock().await.contains_key(&main.id));
}

/// Byte-for-byte snapshot of the `LaunchConfig` the daemon hands each engine adapter
/// (and of the persona file it seeds), so engine-scoped changes cannot silently alter
/// what Claude Code, Codex or Gemini receive. Regenerate with
/// `HESPA_UPDATE_SNAPSHOTS=1 cargo test -p hespa-daemon launch_config_snapshot` only for
/// intended changes.
#[tokio::test]
async fn launch_config_snapshot_for_every_engine() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    std::fs::write(store.shared_user_md_path(), "- Prefers short answers\n").unwrap();
    let launches = Arc::new(Mutex::new(Vec::new()));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::new(AtomicUsize::new(0)),
    });
    let mgr = SessionManager::new(store, factory, None, "test-host".to_owned());
    let mut out = String::new();
    for engine in [
        EngineKind::ClaudeCode,
        EngineKind::Codex,
        EngineKind::Gemini,
        EngineKind::Antigravity,
    ] {
        let ws = tmp.path().join(engine.as_str());
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: format!("snap-{}", engine.as_str()),
                engine,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Reviewer".to_owned(),
                model: Some("model-x".to_owned()),
                effort: ReasoningEffort::High,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::AcceptEdits,
            })
            .unwrap();
        launches.lock().await.clear();
        mgr.send_message(main.id, Uuid::new_v4(), "hi".to_owned(), InboxMode::Queue)
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while launches.lock().await.is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no launch for {engine:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let cfg = launches.lock().await[0].clone();
        let persona =
            std::fs::read_to_string(ws.join(crate::db::persona_filename(engine))).unwrap();
        let rendered = format!("## {}\n{cfg:#?}\n### persona\n{persona}", engine.as_str())
            .replace(&tmp.path().display().to_string(), "<tmp>")
            .replace(&main.engine_session_id.to_string(), "<engine-session>")
            .replace(&bot.id.to_string(), "<bot>")
            .replace(&main.id.to_string(), "<session>");
        out.push_str(&rendered);
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/snapshots/launch_configs.txt");
    if std::env::var("HESPA_UPDATE_SNAPSHOTS").is_ok_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &out).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap();
    assert!(
        expected == out,
        "launch config snapshot changed; regenerate only for intended changes.\n--- actual ---\n{out}"
    );
}

#[tokio::test]
async fn isolated_antigravity_profile_is_opt_in_restarts_and_notices_once() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let launches = Arc::new(Mutex::new(Vec::new()));
    let stops = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(RecordingFactory {
        launches: Arc::clone(&launches),
        stops: Arc::clone(&stops),
    });
    let mgr = SessionManager::new(Arc::clone(&store), factory, None, "test-host".to_owned());
    let mut bcast = mgr.subscribe();
    let (bot, main) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "agy-bot".to_owned(),
            engine: EngineKind::Antigravity,
            workspace_path: tmp.path().join("agy-ws").to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    assert_eq!(bot.isolated_profile, None);
    let profile = tmp
        .path()
        .join("engines")
        .join("antigravity")
        .join(bot.id.to_string());
    assert_eq!(mgr.antigravity_profile_dir(bot.id), profile);
    let notices = |events: &[SessionEvent], text: &str| {
        events
            .iter()
            .filter(
                |e| matches!(&e.payload, EventPayload::SystemNotice { message } if message == text),
            )
            .count()
    };
    let turn = |text: &'static str| {
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.send_message(main.id, Uuid::new_v4(), text.to_owned(), InboxMode::Queue)
                .await
                .unwrap();
        }
    };

    // Default: shared profile, nothing created.
    turn("turn 1").await;
    wait_until_turn_complete(&mut bcast).await;
    assert_eq!(launches.lock().await[0].antigravity_profile_dir, None);
    assert!(!profile.exists());

    // Opting in restarts the idle process; the resumed session gets the notice once.
    let updated = mgr
        .update_bot(
            bot.id,
            &UpdateBotSpec {
                isolated_profile: Some(Some(true)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.isolated_profile, Some(true));
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    turn("turn 2").await;
    wait_until_turn_complete(&mut bcast).await;
    {
        let recorded = launches.lock().await;
        assert!(recorded[1].resume);
        assert_eq!(
            recorded[1].antigravity_profile_dir.as_deref(),
            Some(profile.as_path())
        );
    }
    let events = store.replay_events(main.id, 0).unwrap();
    assert_eq!(
        notices(&events, super::processes::PROFILE_ISOLATED_NOTICE),
        1
    );

    // A later restart in the same profile says nothing.
    mgr.update_bot(
        bot.id,
        &UpdateBotSpec {
            effort: Some(ReasoningEffort::High),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    turn("turn 3").await;
    wait_until_turn_complete(&mut bcast).await;
    let events = store.replay_events(main.id, 0).unwrap();
    assert_eq!(
        notices(&events, super::processes::PROFILE_ISOLATED_NOTICE),
        1
    );

    // Back to the default (global off): shared profile again, with its own notice.
    mgr.update_bot(
        bot.id,
        &UpdateBotSpec {
            isolated_profile: Some(None),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    turn("turn 4").await;
    wait_until_turn_complete(&mut bcast).await;
    assert_eq!(launches.lock().await[3].antigravity_profile_dir, None);
    let events = store.replay_events(main.id, 0).unwrap();
    assert_eq!(notices(&events, super::processes::PROFILE_SHARED_NOTICE), 1);

    // The global default turns it on for bots without their own setting.
    mgr.set_antigravity_isolated_default(true);
    let bot = store.get_bot(bot.id).unwrap();
    assert!(mgr.bot_uses_isolated_profile(&bot));
    let mut claude = bot.clone();
    claude.engine = EngineKind::ClaudeCode;
    assert!(!mgr.bot_uses_isolated_profile(&claude));
}

/// Found by the feature audit: partial `auto-*` folders of failed scheduled backups counted
/// toward `keep_last`, so repeated failures rotated out the good snapshots.
#[test]
fn scheduled_backups_keep_complete_snapshots_and_ignore_partial_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("data")).unwrap();
    let root = tmp.path().join("backups");
    for name in ["auto-20200101-000000", "auto-20200102-000000"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("hespa.db"), b"old").unwrap();
    }
    // Leftover of a failed run: no hespa.db.
    std::fs::create_dir_all(root.join("auto-20200103-000000")).unwrap();

    let (snap, files, pruned) = run_auto_backup(&store, &root, 2).unwrap();
    assert!(snap.join("hespa.db").is_file());
    assert_eq!(files[0], "hespa.db");
    assert_eq!(pruned, 1);
    assert!(!root.join("auto-20200101-000000").exists());
    assert!(root.join("auto-20200102-000000").join("hespa.db").is_file());
    assert!(root.join("auto-20200103-000000").exists());
}
