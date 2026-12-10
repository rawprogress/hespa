//! Claude Code control-protocol integration: live model / permission-mode switches with
//! restart fallback, `tool_pre` hooks answered through engine hook callbacks, and the
//! per-session context meter.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use hespa_engine::{
    EngineCapabilities, EngineHealth, ToolHookCall, ToolHookPhase, ToolHookVerdict, ToolHooks,
};
use hespa_proto::{
    AuthMode, ContextUsage, HookAction, HookConfig, PermissionMode, ReasoningEffort, TurnUsage,
};

use super::*;

#[derive(Default)]
struct LiveState {
    launches: Vec<LaunchConfig>,
    hooks: Vec<Option<ToolHooks>>,
    mode_calls: Vec<PermissionMode>,
    model_calls: Vec<Option<String>>,
}

#[derive(Clone, Default)]
struct LiveFactory {
    state: Arc<Mutex<LiveState>>,
    /// When `true`, `set_permission_mode` / `set_model` fail like an old CLI would.
    reject_live: Arc<AtomicBool>,
    stops: Arc<AtomicUsize>,
}

struct LiveHandle {
    tx: Mutex<Option<mpsc::Sender<EventPayload>>>,
    factory: LiveFactory,
}

#[async_trait]
impl EngineHandle for LiveHandle {
    async fn send_user_message(&self, _delivery_id: Uuid, text: &str) -> Result<(), EngineError> {
        let tx = self.tx.lock().await.clone();
        if let Some(tx) = tx {
            let _ = tx
                .send(EventPayload::TurnComplete {
                    usage: TurnUsage {
                        context: Some(ContextUsage {
                            used_tokens: 20_000,
                            window_tokens: 1_000_000,
                        }),
                        ..TurnUsage::default()
                    },
                    is_error: false,
                    result_text: Some(format!("echo:{text}")),
                })
                .await;
            // The refined `get_context_usage` measurement follows the result.
            let _ = tx
                .send(EventPayload::ContextUsage {
                    usage: ContextUsage {
                        used_tokens: 24_000,
                        window_tokens: 400_000,
                    },
                })
                .await;
        }
        Ok(())
    }

    async fn respond_permission(
        &self,
        _request_id: &str,
        _behavior: PermissionBehavior,
        _original_input: Value,
    ) -> Result<(), EngineError> {
        Ok(())
    }

    async fn interrupt(&self) -> Result<(), EngineError> {
        Ok(())
    }

    async fn set_permission_mode(&self, mode: PermissionMode) -> Result<(), EngineError> {
        if self.factory.reject_live.load(Ordering::SeqCst) {
            return Err(EngineError::ControlRequest {
                subtype: "set_permission_mode".to_owned(),
                message: "unsupported".to_owned(),
            });
        }
        self.factory.state.lock().await.mode_calls.push(mode);
        Ok(())
    }

    async fn set_model(&self, model: Option<&str>) -> Result<(), EngineError> {
        if self.factory.reject_live.load(Ordering::SeqCst) {
            return Err(EngineError::Unsupported("set_model"));
        }
        self.factory
            .state
            .lock()
            .await
            .model_calls
            .push(model.map(str::to_owned));
        Ok(())
    }

    async fn stop(&self) -> Result<(), EngineError> {
        self.factory.stops.fetch_add(1, Ordering::SeqCst);
        self.tx.lock().await.take();
        Ok(())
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

#[async_trait]
impl EngineFactory for LiveFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        self.spawn_with_tool_hooks(config, None).await
    }

    async fn spawn_with_tool_hooks(
        &self,
        config: LaunchConfig,
        hooks: Option<ToolHooks>,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        let mut state = self.state.lock().await;
        state.launches.push(config);
        state.hooks.push(hooks);
        let (tx, rx) = mpsc::channel(16);
        Ok((
            Box::new(LiveHandle {
                tx: Mutex::new(Some(tx)),
                factory: self.clone(),
            }),
            rx,
        ))
    }

    fn supports_tool_hooks(&self, engine: EngineKind) -> bool {
        engine == EngineKind::ClaudeCode
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        Ok(EngineHealth {
            binary_path: "live-test".to_owned(),
            version: "test".to_owned(),
            logged_in: true,
            auth_method: None,
            subscription_type: None,
        })
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    store: Arc<Store>,
    mgr: Arc<SessionManager>,
    factory: LiveFactory,
    bot: Bot,
    session: Session,
    bcast: broadcast::Receiver<DaemonBroadcast>,
}

fn harness() -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = LiveFactory::default();
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "test-host".to_owned(),
    );
    let bcast = mgr.subscribe();
    let (bot, session) = mgr
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "switcher".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
            persona: "Test".to_owned(),
            model: Some("haiku".to_owned()),
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    Harness {
        _tmp: tmp,
        store,
        mgr,
        factory,
        bot,
        session,
        bcast,
    }
}

async fn run_turn(h: &mut Harness, text: &str) {
    h.mgr
        .send_message(
            h.session.id,
            Uuid::new_v4(),
            text.to_owned(),
            InboxMode::Queue,
        )
        .await
        .unwrap();
    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("timed out waiting for TurnComplete"),
            msg = h.bcast.recv() => {
                if let Ok(DaemonBroadcast::Event(ev)) = msg
                    && matches!(ev.payload, EventPayload::TurnComplete { .. })
                {
                    return;
                }
            }
        }
    }
}

async fn wait_for_context(h: &Harness, expected: ContextUsage) {
    for _ in 0..200 {
        if h.store.get_session(h.session.id).unwrap().context == Some(expected) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "session context never reached {expected:?}: {:?}",
        h.store.get_session(h.session.id).unwrap().context
    );
}

#[tokio::test]
async fn mode_and_model_switch_live_without_restart_and_fall_back_to_restart() {
    let mut h = harness();
    run_turn(&mut h, "turn 1").await;
    assert_eq!(h.factory.state.lock().await.launches.len(), 1);

    // Permission mode switch: control request on the warm process, no stop/respawn.
    h.mgr
        .update_bot(
            h.bot.id,
            &UpdateBotSpec {
                permissions: Some(PermissionMode::Plan),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // Model switch, including back to the CLI default.
    h.mgr
        .update_bot(
            h.bot.id,
            &UpdateBotSpec {
                model: Some(Some("sonnet".to_owned())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    h.mgr
        .update_bot(
            h.bot.id,
            &UpdateBotSpec {
                model: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    {
        let state = h.factory.state.lock().await;
        assert_eq!(state.mode_calls, vec![PermissionMode::Plan]);
        assert_eq!(state.model_calls, vec![Some("sonnet".to_owned()), None]);
    }
    assert_eq!(h.factory.stops.load(Ordering::SeqCst), 0);
    run_turn(&mut h, "turn 2").await;
    assert_eq!(h.factory.state.lock().await.launches.len(), 1);

    // An engine that rejects the live switch falls back to restarting the idle process.
    h.factory.reject_live.store(true, Ordering::SeqCst);
    h.mgr
        .update_bot(
            h.bot.id,
            &UpdateBotSpec {
                permissions: Some(PermissionMode::AcceptEdits),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(h.factory.stops.load(Ordering::SeqCst), 1);
    run_turn(&mut h, "turn 3").await;
    let state = h.factory.state.lock().await;
    assert_eq!(state.launches.len(), 2);
    assert!(state.launches[1].resume);
    assert_eq!(state.launches[1].permissions, PermissionMode::AcceptEdits);
    assert_eq!(state.launches[1].model, None);
}

#[tokio::test]
async fn context_meter_tracks_turns_refinements_compaction_and_clear() {
    let mut h = harness();
    run_turn(&mut h, "hello").await;
    // `TurnComplete` gives the estimate, the following `ContextUsage` refines it.
    wait_for_context(
        &h,
        ContextUsage {
            used_tokens: 24_000,
            window_tokens: 400_000,
        },
    )
    .await;

    // A compaction marker is durable and resets the fill to the post-compaction size.
    h.mgr
        .handle_engine_event(
            h.session.id,
            h.bot.id,
            EventPayload::ContextCompacted {
                trigger: "manual".to_owned(),
                pre_tokens: Some(24_000),
                post_tokens: Some(4_000),
            },
        )
        .await;
    wait_for_context(
        &h,
        ContextUsage {
            used_tokens: 4_000,
            window_tokens: 400_000,
        },
    )
    .await;
    let events = h.store.replay_events(h.session.id, 0).unwrap();
    assert!(events.iter().any(|e| matches!(
        e.payload,
        EventPayload::ContextCompacted {
            post_tokens: Some(4_000),
            ..
        }
    )));
    // The ephemeral measurement itself is never persisted.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::ContextUsage { .. }))
    );

    // `/clear` starts a fresh engine conversation: the meter resets.
    let cleared = h.mgr.clear_session(h.session.id).await.unwrap();
    assert_eq!(cleared.context, None);
}

fn shell_hook(id: &str, command: &str, fail_open: bool) -> HookConfig {
    HookConfig {
        id: id.to_owned(),
        name: id.to_owned(),
        enabled: true,
        events: vec![HookEvent::ToolPre],
        action: HookAction::Shell {
            command: command.to_owned(),
            timeout_secs: 5,
            fail_open,
        },
    }
}

fn bash_call(command: &str) -> ToolHookCall {
    ToolHookCall {
        phase: ToolHookPhase::PreToolUse,
        tool_name: "Bash".to_owned(),
        tool_use_id: Some("toolu_1".to_owned()),
        input: serde_json::json!({ "command": command }),
        permission_mode: Some("bypassPermissions".to_owned()),
    }
}

#[tokio::test]
async fn tool_pre_hooks_register_engine_callbacks_only_when_configured() {
    let mut h = harness();
    run_turn(&mut h, "no hooks yet").await;
    assert!(h.factory.state.lock().await.hooks[0].is_none());

    // A deny hook (exit 2 for `rm`), a failing fail-open hook and an annotating hook.
    h.store
        .upsert_hook(&shell_hook(
            "deny-rm",
            r#"grep -q '"command":"rm' && { echo 'rm is not allowed' >&2; exit 2; }; exit 0"#,
            false,
        ))
        .unwrap();
    h.store
        .upsert_hook(&shell_hook("broken", "exit 7", true))
        .unwrap();
    h.store
        .upsert_hook(&shell_hook(
            "annotate",
            r#"cat >/dev/null; printf '{"additional_context":"Workspace is a git repo."}'"#,
            false,
        ))
        .unwrap();

    // Hooks take effect for newly started processes.
    h.mgr.stop_session_process(h.session.id).await;
    run_turn(&mut h, "with hooks").await;
    let hooks = h.factory.state.lock().await.hooks[1].clone().unwrap();
    // Budget: three 5s hooks plus margin; a missed answer denies (not all hooks fail-open).
    assert_eq!(hooks.timeout, Duration::from_secs(20));
    assert!(!hooks.fail_open);
    assert!(
        h.mgr
            .warm
            .lock()
            .await
            .get(&h.session.id)
            .is_some_and(|p| p.tool_hooks.is_some())
    );

    let denied = hooks.handler.on_tool_hook(bash_call("rm -rf build")).await;
    assert_eq!(denied.verdict, Some(ToolHookVerdict::Deny));
    assert_eq!(denied.reason.as_deref(), Some("rm is not allowed"));

    // The failing hook is fail-open: the call continues, annotated by the third hook.
    let allowed = hooks.handler.on_tool_hook(bash_call("ls")).await;
    assert_eq!(allowed.verdict, None);
    assert_eq!(
        allowed.additional_context.as_deref(),
        Some("Workspace is a git repo.")
    );
    let audit = h.store.list_audit(None, None, 50).unwrap();
    assert!(audit.iter().any(|a| a.kind == "hook_block"));
    assert!(audit.iter().any(|a| a.kind == "hook_error"));

    // By default (no `fail_open`) a failing hook denies the call.
    h.store
        .upsert_hook(&shell_hook("broken", "exit 7", false))
        .unwrap();
    let closed = hooks.handler.on_tool_hook(bash_call("ls")).await;
    assert_eq!(closed.verdict, Some(ToolHookVerdict::Deny));
    assert!(
        closed
            .reason
            .unwrap_or_default()
            .contains("ToolPre hook `broken` failed")
    );
}

fn hook_notices(h: &Harness) -> Vec<String> {
    h.store
        .replay_events(h.session.id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.payload {
            EventPayload::SystemNotice { message } if message.starts_with("Tool hooks changed") => {
                Some(message)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn tool_pre_hook_changes_restart_warm_processes_at_next_idle_point() {
    let mut h = harness();
    run_turn(&mut h, "no hooks yet").await;
    assert_eq!(h.factory.state.lock().await.launches.len(), 1);

    // Adding a hook stops the idle process; the next message starts one with callbacks.
    h.mgr
        .upsert_hook(&shell_hook("guard", "exit 0", false))
        .await
        .unwrap();
    assert!(!h.mgr.warm.lock().await.contains_key(&h.session.id));
    assert_eq!(h.factory.stops.load(Ordering::SeqCst), 1);
    assert_eq!(
        hook_notices(&h),
        vec!["Tool hooks changed: the engine restarts with them on the next message."]
    );
    run_turn(&mut h, "with hook").await;
    {
        let state = h.factory.state.lock().await;
        assert_eq!(state.launches.len(), 2);
        assert!(state.hooks[1].is_some());
    }

    // A new command with the same timeout is evaluated live: no restart.
    h.mgr
        .upsert_hook(&shell_hook("guard", "exit 2", false))
        .await
        .unwrap();
    assert!(h.mgr.warm.lock().await.contains_key(&h.session.id));
    assert_eq!(h.factory.stops.load(Ordering::SeqCst), 1);
    assert_eq!(hook_notices(&h).len(), 1);

    // Removing the hook during a turn marks the process; the turn is not interrupted.
    if let Some(p) = h.mgr.warm.lock().await.get_mut(&h.session.id) {
        p.running = true;
    }
    h.mgr.delete_hook("guard").await.unwrap();
    assert!(
        h.mgr
            .warm
            .lock()
            .await
            .get(&h.session.id)
            .is_some_and(|p| p.restart_when_idle)
    );
    assert_eq!(h.factory.stops.load(Ordering::SeqCst), 1);
    assert_eq!(
        hook_notices(&h).last().map(String::as_str),
        Some("Tool hooks changed: the engine restarts with them after the current turn.")
    );

    // Once idle, the next message restarts the process without callbacks.
    if let Some(p) = h.mgr.warm.lock().await.get_mut(&h.session.id) {
        p.running = false;
    }
    run_turn(&mut h, "after removal").await;
    assert_eq!(h.factory.stops.load(Ordering::SeqCst), 2);
    let state = h.factory.state.lock().await;
    assert_eq!(state.launches.len(), 3);
    assert!(state.hooks[2].is_none());
}

#[test]
fn restricted_sessions_only_lower_elevated_modes() {
    use super::taint::restricted_mode;
    for mode in [
        PermissionMode::BypassPermissions,
        PermissionMode::AcceptEdits,
    ] {
        assert_eq!(restricted_mode(mode, true), PermissionMode::Manual);
        assert_eq!(restricted_mode(mode, false), mode);
    }
    for mode in [
        PermissionMode::Manual,
        PermissionMode::Plan,
        PermissionMode::DontAsk,
        PermissionMode::Auto,
    ] {
        assert_eq!(restricted_mode(mode, true), mode);
    }
}

#[tokio::test]
async fn tainted_sessions_drop_elevated_modes_live_and_on_operator_changes() {
    let mut h = harness();
    run_turn(&mut h, "turn 1").await;
    assert_eq!(
        h.factory.state.lock().await.launches[0].permissions,
        PermissionMode::BypassPermissions
    );

    // Untrusted content arrives: the warm process switches to `manual` before it is queued.
    h.mgr
        .taint_session(h.session.id, TaintSource::Channel)
        .await;
    assert!(h.mgr.session_tools_restricted(h.session.id).await);
    assert_eq!(
        h.factory.state.lock().await.mode_calls,
        vec![PermissionMode::Manual]
    );
    run_turn(&mut h, "turn 2").await;
    assert_eq!(h.factory.state.lock().await.launches.len(), 1);

    // The operator raising the bot's mode does not lift the session out of `manual`.
    h.mgr
        .update_bot(
            h.bot.id,
            &UpdateBotSpec {
                permissions: Some(PermissionMode::AcceptEdits),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        h.factory.state.lock().await.mode_calls,
        vec![PermissionMode::Manual, PermissionMode::Manual]
    );
    // Restarts (and daemon restarts) launch it in `manual` too.
    let restarted = SessionManager::new(
        Arc::clone(&h.store),
        Arc::new(h.factory.clone()),
        None,
        "test-host".to_owned(),
    );
    assert_eq!(
        restarted
            .effective_permissions(h.session.id, PermissionMode::BypassPermissions)
            .await,
        PermissionMode::Manual
    );
}

#[tokio::test]
async fn engines_without_a_live_switch_restart_in_manual_before_the_next_turn() {
    let mut h = harness();
    h.factory.reject_live.store(true, Ordering::SeqCst);
    run_turn(&mut h, "turn 1").await;
    h.mgr
        .taint_session(h.session.id, TaintSource::Webhook)
        .await;
    run_turn(&mut h, "turn 2").await;
    let state = h.factory.state.lock().await;
    assert_eq!(state.launches.len(), 2);
    assert!(state.launches[1].resume);
    assert_eq!(state.launches[1].permissions, PermissionMode::Manual);
    assert_eq!(h.factory.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn trusted_sources_keep_the_mode_until_untrusted_tools_content_arrives() {
    let mut h = harness();
    h.mgr.set_source_tool_trust(ToolTrustOptIns {
        email: true,
        ..ToolTrustOptIns::default()
    });
    run_turn(&mut h, "turn 1").await;

    h.mgr
        .taint_session(h.session.id, TaintSource::Channel)
        .await;
    assert!(h.mgr.is_session_untrusted(h.session.id).await);
    assert!(!h.mgr.session_tools_restricted(h.session.id).await);
    assert!(h.factory.state.lock().await.mode_calls.is_empty());

    // A child thread inherits the parent's trust.
    let trusted_child = h
        .mgr
        .create_thread_with_worktree(
            h.bot.id,
            "child",
            false,
            Some(TaintSource::Inherit(h.session.id)),
        )
        .await
        .unwrap();
    assert!(h.mgr.is_session_untrusted(trusted_child.id).await);
    assert!(!h.mgr.session_tools_restricted(trusted_child.id).await);

    // Content from a source without tool trust restricts the session for good.
    h.mgr.taint_session(h.session.id, TaintSource::GitHub).await;
    h.mgr
        .taint_session(h.session.id, TaintSource::Channel)
        .await;
    assert!(h.mgr.session_tools_restricted(h.session.id).await);
    assert_eq!(
        h.factory.state.lock().await.mode_calls,
        vec![PermissionMode::Manual]
    );
    let restricted_child = h
        .mgr
        .create_thread_with_worktree(
            h.bot.id,
            "child 2",
            false,
            Some(TaintSource::Inherit(h.session.id)),
        )
        .await
        .unwrap();
    assert!(h.mgr.session_tools_restricted(restricted_child.id).await);

    let taints = h.store.list_session_taints().unwrap();
    assert_eq!(taints.get(&h.session.id), Some(&false));
    assert_eq!(taints.get(&trusted_child.id), Some(&true));
    run_turn(&mut h, "turn 2").await;
}
