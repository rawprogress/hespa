//! Session/turn correctness regression tests.
//!
//! `ManualFactory` spawns fake engine processes whose events, exit, and spawn timing
//! are scripted by the test, so interleavings that are rare with a real CLI become
//! deterministic. `RecordingReplayFactory` runs the recorded Claude Code fixtures.

use std::future::Future;

use async_trait::async_trait;
use hespa_engine::{EngineCapabilities, EngineHealth};
use hespa_proto::{AuthMode, PermissionMode, ReasoningEffort, TurnUsage};
use tokio::sync::oneshot;

use super::*;

#[derive(Debug, Clone)]
pub(super) struct Sent {
    pub(super) process: usize,
    pub(super) delivery_id: Uuid,
    pub(super) text: String,
}

#[derive(Default)]
struct ManualState {
    launches: Vec<LaunchConfig>,
    procs: Vec<Option<mpsc::Sender<EventPayload>>>,
    sends: Vec<Sent>,
    interrupts: usize,
    fail_spawns: usize,
    hold_spawn: Option<oneshot::Receiver<()>>,
}

#[derive(Clone, Default)]
pub(super) struct ManualFactory {
    state: Arc<Mutex<ManualState>>,
}

impl ManualFactory {
    pub(super) async fn emit(&self, process: usize, payload: EventPayload) {
        let tx = self.state.lock().await.procs[process].clone();
        tx.expect("process already exited")
            .send(payload)
            .await
            .expect("reader loop gone");
    }

    pub(super) async fn reply(&self, process: usize, text: &str) {
        self.emit(
            process,
            EventPayload::AssistantText {
                text: text.to_owned(),
                thinking_duration_ms: None,
            },
        )
        .await;
        self.emit(
            process,
            EventPayload::TurnComplete {
                usage: TurnUsage::default(),
                is_error: false,
                result_text: Some(text.to_owned()),
            },
        )
        .await;
    }

    /// Simulates the engine process exiting (its event stream closes).
    async fn exit(&self, process: usize) {
        self.state.lock().await.procs[process].take();
    }

    pub(super) async fn sends(&self) -> Vec<Sent> {
        self.state.lock().await.sends.clone()
    }

    pub(super) async fn launches(&self) -> Vec<LaunchConfig> {
        self.state.lock().await.launches.clone()
    }

    pub(super) async fn interrupts(&self) -> usize {
        self.state.lock().await.interrupts
    }

    /// Blocks the next spawn (after its MCP config was written) until the sender fires.
    async fn hold_next_spawn(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.state.lock().await.hold_spawn = Some(rx);
        tx
    }

    async fn fail_next_spawns(&self, count: usize) {
        self.state.lock().await.fail_spawns = count;
    }
}

struct ManualHandle {
    index: usize,
    state: Arc<Mutex<ManualState>>,
}

#[async_trait]
impl EngineHandle for ManualHandle {
    async fn send_user_message(&self, delivery_id: Uuid, text: &str) -> Result<(), EngineError> {
        let mut state = self.state.lock().await;
        if state.procs[self.index].is_none() {
            return Err(EngineError::StdinClosed);
        }
        state.sends.push(Sent {
            process: self.index,
            delivery_id,
            text: text.to_owned(),
        });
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
        self.state.lock().await.interrupts += 1;
        Ok(())
    }

    async fn stop(&self) -> Result<(), EngineError> {
        self.state.lock().await.procs[self.index].take();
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

    /// Emulates Claude Code: messages sent during a turn join it.
    fn supports_mid_turn_steer(&self) -> bool {
        true
    }
}

#[async_trait]
impl EngineFactory for ManualFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        let hold = self.state.lock().await.hold_spawn.take();
        if let Some(hold) = hold {
            let _ = hold.await;
        }
        let mut state = self.state.lock().await;
        if state.fail_spawns > 0 {
            state.fail_spawns -= 1;
            return Err(EngineError::HealthCheck(
                "simulated spawn failure".to_owned(),
            ));
        }
        let (tx, rx) = mpsc::channel(64);
        state.launches.push(config);
        state.procs.push(Some(tx));
        let handle = ManualHandle {
            index: state.procs.len() - 1,
            state: Arc::clone(&self.state),
        };
        Ok((Box::new(handle), rx))
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        Ok(EngineHealth {
            binary_path: "manual-test".to_owned(),
            version: "test".to_owned(),
            logged_in: true,
            auth_method: None,
            subscription_type: None,
        })
    }
}

/// Replays a recorded Claude Code transcript and records every launch config.
#[derive(Clone)]
struct RecordingReplayFactory {
    inner: hespa_engine::replay::ReplayEngineFactory,
    launches: Arc<Mutex<Vec<LaunchConfig>>>,
}

#[async_trait]
impl EngineFactory for RecordingReplayFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        self.launches.lock().await.push(config.clone());
        self.inner.spawn(config).await
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        self.inner.check_health().await
    }
}

pub(super) async fn wait_until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check().await {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    store: Arc<Store>,
    mgr: Arc<SessionManager>,
    factory: ManualFactory,
    session: Session,
}

pub(super) fn bot_spec(tmp: &tempfile::TempDir) -> CreateBotSpec {
    CreateBotSpec {
        acp: None,
        name: "racer".to_owned(),
        engine: EngineKind::ClaudeCode,
        workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
        persona: "Test".to_owned(),
        model: None,
        effort: ReasoningEffort::Default,
        auth_mode: AuthMode::Subscription,
        permissions: PermissionMode::BypassPermissions,
    }
}

async fn harness() -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = ManualFactory::default();
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "test-host".to_owned(),
    );
    let (_bot, session) = mgr.create_bot(&bot_spec(&tmp)).unwrap();
    Harness {
        _tmp: tmp,
        store,
        mgr,
        factory,
        session,
    }
}

fn bearer_from_config(path: &Path) -> String {
    let raw = std::fs::read_to_string(path).unwrap();
    let cfg: Value = serde_json::from_str(&raw).unwrap();
    cfg["mcpServers"]["hespa"]["headers"]["Authorization"]
        .as_str()
        .unwrap()
        .strip_prefix("Bearer ")
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn late_exit_of_old_process_keeps_new_process_mcp_token_and_config() {
    let h = harness().await;
    h.mgr
        .set_mcp_url("http://127.0.0.1:7420/mcp".to_owned())
        .await;
    let sid = h.session.id;

    h.mgr
        .send_message(sid, Uuid::new_v4(), "one".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    h.factory.reply(0, "done one").await;
    let old_cfg = h.factory.launches().await[0]
        .mcp_config_path
        .clone()
        .unwrap();
    let old_token = bearer_from_config(&old_cfg);

    // A restart drops the old process from the warm pool, but its reader loop has not
    // seen the exit yet when the replacement process is being spawned.
    let mgr = Arc::clone(&h.mgr);
    wait_until("turn one is complete", || {
        let mgr = Arc::clone(&mgr);
        async move { !mgr.warm.lock().await.get(&sid).is_some_and(|p| p.running) }
    })
    .await;
    h.mgr.warm.lock().await.remove(&sid);
    let release = h.factory.hold_next_spawn().await;
    let mgr = Arc::clone(&h.mgr);
    let second = tokio::spawn(async move {
        mgr.send_message(sid, Uuid::new_v4(), "two".to_owned(), InboxMode::Queue)
            .await
    });

    // The new process's config is written before the spawn call blocks.
    let runtime_dir = h.store.runtime_dir();
    let new_cfg = {
        let mut found = None;
        wait_until("the new MCP config is written", || {
            found = std::fs::read_dir(&runtime_dir).ok().and_then(|dir| {
                dir.filter_map(Result::ok)
                    .map(|e| e.path())
                    .find(|p| p != &old_cfg && p.extension().is_some_and(|x| x == "json"))
            });
            let ready = found.is_some();
            async move { ready }
        })
        .await;
        found.unwrap()
    };
    let new_token = bearer_from_config(&new_cfg);
    assert_ne!(old_token, new_token);

    // The old process exits now; its cleanup must only release its own token and file.
    h.factory.exit(0).await;
    let registry = Arc::clone(h.mgr.mcp_registry());
    let token = old_token.clone();
    wait_until("the old token is revoked", || {
        let registry = Arc::clone(&registry);
        let token = token.clone();
        async move { registry.resolve(&token).await.is_none() }
    })
    .await;
    wait_until("the old config is removed", || {
        let gone = !old_cfg.exists();
        async move { gone }
    })
    .await;

    release.send(()).unwrap();
    second.await.unwrap().unwrap();
    assert!(
        h.mgr.mcp_registry().resolve(&new_token).await.is_some(),
        "the new process must keep its MCP token"
    );
    assert!(new_cfg.exists(), "the new process must keep its MCP config");
    assert_eq!(h.factory.launches().await[1].mcp_config_path, Some(new_cfg));
    assert_eq!(h.factory.sends().await.last().map(|s| s.process), Some(1));
}

#[tokio::test]
async fn forked_claude_session_resumes_its_own_transcript_after_restart() {
    use hespa_engine::claude::ClaudeEngineFactory;

    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = RecordingReplayFactory {
        inner: hespa_engine::replay::ReplayEngineFactory::builtin_fixture(),
        launches: Arc::new(Mutex::new(Vec::new())),
    };
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "test-host".to_owned(),
    );
    let (_bot, main) = mgr.create_bot(&bot_spec(&tmp)).unwrap();
    store.mark_engine_started(main.id).unwrap();
    let fork = mgr.fork_session(main.id, "fork", None).unwrap();
    let parent_engine_id = store.get_session(main.id).unwrap().engine_session_id;

    let mut bcast = mgr.subscribe();
    let turn_done = |bcast: &mut broadcast::Receiver<DaemonBroadcast>| {
        let mut rx = bcast.resubscribe();
        async move {
            tokio::time::timeout(Duration::from_secs(10), async move {
                loop {
                    if let Ok(DaemonBroadcast::Event(ev)) = rx.recv().await
                        && ev.session_id == fork.id
                        && matches!(ev.payload, EventPayload::TurnComplete { .. })
                    {
                        return;
                    }
                }
            })
            .await
            .unwrap();
        }
    };

    let first = turn_done(&mut bcast);
    mgr.send_message(
        fork.id,
        Uuid::new_v4(),
        "start".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    first.await;

    // Restart the engine process (idle reap / daemon restart) and send a follow-up.
    let mgr_ref = Arc::clone(&mgr);
    let fork_id = fork.id;
    wait_until("the fork turn is idle", || {
        let mgr = Arc::clone(&mgr_ref);
        async move {
            !mgr.warm
                .lock()
                .await
                .get(&fork_id)
                .is_some_and(|p| p.running)
        }
    })
    .await;
    let handle = mgr
        .warm
        .lock()
        .await
        .remove(&fork.id)
        .map(|p| p.handle)
        .unwrap();
    handle.stop().await.unwrap();
    let second = turn_done(&mut bcast);
    mgr.send_message(
        fork.id,
        Uuid::new_v4(),
        "again".to_owned(),
        InboxMode::Queue,
    )
    .await
    .unwrap();
    second.await;

    let persisted = store.get_session(fork.id).unwrap().engine_session_id;
    let launches = factory.launches.lock().await.clone();
    assert_eq!(launches.len(), 2);

    // First spawn forks the parent transcript under the persisted fork id...
    let fork_args = ClaudeEngineFactory::build_args(&launches[0]);
    assert!(fork_args.windows(3).any(|w| w
        == [
            "--fork-session",
            "--resume",
            parent_engine_id.to_string().as_str()
        ]));
    assert!(
        fork_args
            .windows(2)
            .any(|w| w == ["--session-id", persisted.to_string().as_str()])
    );

    // ...so the restart resumes exactly that transcript instead of losing the context.
    let resume_args = ClaudeEngineFactory::build_args(&launches[1]);
    assert!(
        resume_args
            .windows(2)
            .any(|w| w == ["--resume", persisted.to_string().as_str()])
    );
    assert!(!resume_args.iter().any(|a| a == "--fork-session"));
}

pub(super) async fn wait_for_sends(factory: &ManualFactory, count: usize) -> Vec<Sent> {
    let f = factory.clone();
    wait_until(&format!("{count} messages reached the engine"), || {
        let f = f.clone();
        async move { f.sends().await.len() >= count }
    })
    .await;
    factory.sends().await
}

async fn wait_for_inbox(store: &Arc<Store>, delivery_id: Uuid, status: &str) {
    let store = Arc::clone(store);
    wait_until(&format!("inbox row is {status}"), || {
        let current = store.inbox_status(delivery_id);
        async move { current.as_deref() == Some(status) }
    })
    .await;
}

/// `(delivery_id, steered)` of every recorded user message, in order.
fn steered_flags(store: &Arc<Store>, sid: Uuid) -> Vec<(Uuid, bool)> {
    store
        .replay_events(sid, 0)
        .unwrap()
        .into_iter()
        .filter_map(|ev| match ev.payload {
            EventPayload::UserMessage {
                delivery_id,
                steered,
                ..
            } => Some((delivery_id, steered)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn steer_into_running_turn_is_delivered_once_and_finishes_with_that_turn() {
    let h = harness().await;
    let sid = h.session.id;
    let first = Uuid::new_v4();
    h.mgr
        .send_message(sid, first, "work".to_owned(), InboxMode::Queue)
        .await
        .unwrap();

    let steer = Uuid::new_v4();
    h.mgr
        .send_message(sid, steer, "also this".to_owned(), InboxMode::Steer)
        .await
        .unwrap();
    // A client retry of the same delivery must not reach the engine again.
    h.mgr
        .send_message(sid, steer, "also this".to_owned(), InboxMode::Steer)
        .await
        .unwrap();

    let sends = wait_for_sends(&h.factory, 2).await;
    assert_eq!(
        sends.iter().map(|s| s.delivery_id).collect::<Vec<_>>(),
        [first, steer]
    );
    // Tracked as part of the running turn, not reported done before the turn ends.
    assert_eq!(h.store.inbox_status(steer).as_deref(), Some("running"));
    // The recorded user messages tell clients what happened to each delivery.
    assert_eq!(
        steered_flags(&h.store, sid),
        [(first, false), (steer, true)]
    );

    h.factory.reply(0, "both handled").await;
    wait_for_inbox(&h.store, steer, "done").await;
    wait_for_inbox(&h.store, first, "done").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.factory.sends().await.len(), 2, "no second delivery");
}

#[tokio::test]
async fn steer_already_claimed_by_the_pump_is_not_sent_again() {
    let h = harness().await;
    let sid = h.session.id;
    h.mgr
        .send_message(sid, Uuid::new_v4(), "work".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    wait_for_sends(&h.factory, 1).await;

    // The pump claimed the steer row (as its own turn) before the steer path ran.
    let steer = Uuid::new_v4();
    let item = h
        .store
        .enqueue_inbox(sid, steer, "late steer", InboxMode::Steer, &[])
        .unwrap()
        .unwrap();
    assert_eq!(
        h.store.claim_next_inbox(sid).unwrap().map(|i| i.id),
        Some(item.id)
    );

    assert!(h.mgr.try_steer(sid, &item).await.unwrap());
    assert_eq!(
        h.factory.sends().await.len(),
        1,
        "steer must not deliver twice"
    );
    assert!(h.mgr.warm.lock().await[&sid].steered_inbox_ids.is_empty());
}

#[tokio::test]
async fn steered_message_fails_when_the_engine_exits_before_the_turn_ends() {
    let h = harness().await;
    let sid = h.session.id;
    h.mgr
        .send_message(sid, Uuid::new_v4(), "work".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    let steer = Uuid::new_v4();
    h.mgr
        .send_message(sid, steer, "also this".to_owned(), InboxMode::Steer)
        .await
        .unwrap();
    wait_for_sends(&h.factory, 2).await;

    h.factory.exit(0).await;
    wait_for_inbox(&h.store, steer, "failed").await;
}

#[tokio::test]
async fn failed_spawn_for_one_item_does_not_block_the_rest_of_the_queue() {
    let h = harness().await;
    let sid = h.session.id;
    let release = h.factory.hold_next_spawn().await;
    h.factory.fail_next_spawns(1).await;

    let doomed = Uuid::new_v4();
    let mgr = Arc::clone(&h.mgr);
    let first = tokio::spawn(async move {
        mgr.send_message(sid, doomed, "first".to_owned(), InboxMode::Queue)
            .await
    });
    let f = h.factory.clone();
    wait_until("the first spawn is blocked", || {
        let f = f.clone();
        async move { f.state.lock().await.hold_spawn.is_none() }
    })
    .await;

    // Queued behind the item whose spawn is about to fail.
    let queued = Uuid::new_v4();
    h.mgr
        .send_message(sid, queued, "second".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    release.send(()).unwrap();
    assert!(first.await.unwrap().is_err());

    let sends = wait_for_sends(&h.factory, 1).await;
    assert_eq!(sends[0].delivery_id, queued);
    assert_eq!(sends[0].text, "second");
    assert_eq!(h.store.inbox_status(doomed).as_deref(), Some("failed"));
    let events = h.store.replay_events(sid, 0).unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.payload, EventPayload::Error { message } if message.contains("simulated spawn failure")))
    );
}

#[tokio::test]
async fn inbox_waits_for_startup_to_complete_before_spawning_engines() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());

    // A message persisted by a previous daemon run, still pending.
    let session = {
        let factory = ManualFactory::default();
        let mgr = SessionManager::new_awaiting_startup(
            Arc::clone(&store),
            Arc::new(factory),
            None,
            "test-host".to_owned(),
        );
        mgr.create_bot(&bot_spec(&tmp)).unwrap().1
    };
    let persisted = Uuid::new_v4();
    store
        .enqueue_inbox(session.id, persisted, "from before", InboxMode::Queue, &[])
        .unwrap();

    let factory = ManualFactory::default();
    let mgr = SessionManager::new_awaiting_startup(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "test-host".to_owned(),
    );
    let fresh = Uuid::new_v4();
    mgr.send_message(session.id, fresh, "early".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        factory.launches().await.is_empty(),
        "no engine may start before startup completes"
    );
    assert_eq!(store.inbox_status(persisted).as_deref(), Some("pending"));
    assert_eq!(store.inbox_status(fresh).as_deref(), Some("pending"));

    mgr.set_mcp_url("http://127.0.0.1:7420/mcp".to_owned())
        .await;
    mgr.complete_startup();
    let sends = wait_for_sends(&factory, 1).await;
    assert_eq!(sends[0].delivery_id, persisted);
    let launches = factory.launches().await;
    assert_eq!(launches.len(), 1);
    assert!(
        launches[0].mcp_config_path.is_some(),
        "the first spawn must already see the bound MCP endpoint"
    );
}

#[tokio::test]
async fn boot_fails_job_runs_left_running_by_a_crashed_daemon() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let (bot, _main) = store.create_bot(&bot_spec(&tmp)).unwrap();
    let job = store
        .create_job(&CreateJobSpec {
            bot_id: bot.id,
            name: "nightly".to_owned(),
            kind: hespa_proto::JobKind::Webhook,
            spec: "nightly".to_owned(),
            prompt: "Run the nightly check".to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: hespa_proto::QuotaPolicy::SkipWhenHigh,
            action: JobAction::default(),
            delivery: JobDelivery::default(),
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();
    let run = |outcome, minutes_ago| JobRun {
        id: Uuid::new_v4(),
        job_id: job.id,
        bot_id: bot.id,
        trigger: "schedule".to_owned(),
        outcome,
        session_id: None,
        summary: String::new(),
        started_at: Utc::now() - chrono::Duration::minutes(minutes_ago),
        finished_at: None,
        duration_ms: None,
    };
    let orphaned = run(JobRunOutcome::Running, 5);
    let finished = run(JobRunOutcome::Succeeded, 10);
    store.insert_job_run(&orphaned).unwrap();
    store.insert_job_run(&finished).unwrap();

    let _mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ManualFactory::default()),
        None,
        "test-host".to_owned(),
    );

    let runs = store.list_job_runs(Some(job.id), 10).unwrap();
    let recovered = runs.iter().find(|r| r.id == orphaned.id).unwrap();
    assert_eq!(recovered.outcome, JobRunOutcome::Failed);
    assert!(recovered.summary.contains("Interrupted"));
    assert!(recovered.finished_at.is_some());
    assert!(recovered.duration_ms.unwrap() >= 5 * 60 * 1000);
    let untouched = runs.iter().find(|r| r.id == finished.id).unwrap();
    assert_eq!(untouched.outcome, JobRunOutcome::Succeeded);
    assert!(untouched.finished_at.is_none());
}

#[tokio::test]
async fn openai_completion_on_a_busy_session_returns_its_own_answer() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use tower::ServiceExt;

    let h = harness().await;
    let sid = h.session.id;
    h.mgr
        .send_message(
            sid,
            Uuid::new_v4(),
            "long task".to_owned(),
            InboxMode::Queue,
        )
        .await
        .unwrap();
    wait_for_sends(&h.factory, 1).await;

    let app = crate::server::build_router(Arc::clone(&h.mgr));
    let token = h.mgr.auth_token();
    let request = tokio::spawn(async move {
        let body = serde_json::json!({
            "model": "hespa/racer",
            "messages": [{"role": "user", "content": "quick question"}],
            "stream": false
        })
        .to_string();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice::<Value>(&bytes).unwrap())
    });

    // The API request is queued behind the running turn...
    let store = Arc::clone(&h.store);
    wait_until("the API prompt is queued", || {
        let queued = store
            .replay_events(sid, 0)
            .unwrap()
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::UserMessage { .. }))
            .count()
            == 2;
        async move { queued }
    })
    .await;

    // ...so the running turn's answer must not be returned to it.
    h.factory.reply(0, "answer for the long task").await;
    let sends = wait_for_sends(&h.factory, 2).await;
    assert_eq!(sends[1].text, "quick question");
    h.factory.reply(0, "answer for the quick question").await;

    let (status, body) = request.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "answer for the quick question"
    );
}

#[tokio::test]
async fn engine_exit_mid_turn_fails_api_request_and_steered_delivery_fast() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use tower::ServiceExt;

    let h = harness().await;
    let sid = h.session.id;
    let mut bcast = h.mgr.subscribe();
    let app = crate::server::build_router(Arc::clone(&h.mgr));
    let token = h.mgr.auth_token();
    let request = tokio::spawn(async move {
        let body = serde_json::json!({
            "model": "hespa/racer",
            "messages": [{"role": "user", "content": "do it"}],
            "stream": false
        })
        .to_string();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    });
    wait_for_sends(&h.factory, 1).await;
    let steer = Uuid::new_v4();
    h.mgr
        .send_message(sid, steer, "and this".to_owned(), InboxMode::Steer)
        .await
        .unwrap();
    wait_for_sends(&h.factory, 2).await;

    h.factory.exit(0).await;
    let (status, body) = tokio::time::timeout(Duration::from_secs(5), request)
        .await
        .expect("the API request must fail fast, not wait for the completion timeout")
        .unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("engine process exited"), "{body}");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(DaemonBroadcast::DeliveryFailed { delivery_id, .. }) = bcast.recv().await
                && delivery_id == steer
            {
                return;
            }
        }
    })
    .await
    .expect("the steered delivery must be reported failed");
    assert_eq!(h.store.inbox_status(steer).as_deref(), Some("failed"));
}

#[tokio::test]
async fn stopping_a_running_process_fails_its_turn_delivery() {
    let h = harness().await;
    let sid = h.session.id;
    let mut bcast = h.mgr.subscribe();
    let delivery = Uuid::new_v4();
    h.mgr
        .send_message(sid, delivery, "work".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    wait_for_sends(&h.factory, 1).await;

    h.mgr.stop_session_process(sid).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(DaemonBroadcast::DeliveryFailed { delivery_id, .. }) = bcast.recv().await
                && delivery_id == delivery
            {
                return;
            }
        }
    })
    .await
    .expect("a stopped turn must be reported failed");
    assert_eq!(h.store.inbox_status(delivery).as_deref(), Some("failed"));
}

/// The `(delivery id, origin)` of each `TurnStarted` event, in order.
fn turn_starts(store: &Store, sid: Uuid) -> Vec<(Uuid, Option<hespa_proto::MessageOrigin>)> {
    store
        .replay_events(sid, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.payload {
            EventPayload::TurnStarted {
                delivery_id,
                origin,
            } => Some((delivery_id, origin)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn each_turn_starts_with_the_origin_of_its_own_message() {
    use hespa_proto::{ChannelKind, MessageOrigin};
    let h = harness().await;
    let sid = h.session.id;
    let tg = MessageOrigin::channel(ChannelKind::Telegram, "42");

    // A Telegram turn starts and keeps running.
    let first = Uuid::new_v4();
    h.mgr
        .send_message_with_attachments(
            sid,
            first,
            "run the tests".to_owned(),
            InboxMode::Queue,
            Vec::new(),
            Some(tg.clone()),
        )
        .await
        .unwrap();
    wait_for_sends(&h.factory, 1).await;
    assert_eq!(turn_starts(&h.store, sid), [(first, Some(tg.clone()))]);
    // The chat is stored with the session, so bridges find it after a daemon restart.
    let chats = h.mgr.list_channel_chats(ChannelKind::Telegram).unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!((chats[0].session_id, chats[0].chat.as_str()), (sid, "42"));

    // A local message is queued behind it: no new turn yet.
    let local = Uuid::new_v4();
    h.mgr
        .send_message_with_attachments(
            sid,
            local,
            "and the docs".to_owned(),
            InboxMode::Queue,
            Vec::new(),
            Some(MessageOrigin::Local),
        )
        .await
        .unwrap();
    assert_eq!(turn_starts(&h.store, sid).len(), 1);

    // The Telegram turn ends; the local message's own turn starts with its origin, after
    // every event of the Telegram turn.
    h.factory.reply(0, "all green").await;
    wait_for_sends(&h.factory, 2).await;
    assert_eq!(
        turn_starts(&h.store, sid),
        [(first, Some(tg)), (local, Some(MessageOrigin::Local))]
    );
    let kinds: Vec<&'static str> = h
        .store
        .replay_events(sid, 0)
        .unwrap()
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::TurnStarted { .. } => Some("start"),
            EventPayload::TurnComplete { .. } => Some("complete"),
            EventPayload::AssistantText { .. } => Some("text"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["start", "text", "complete", "start"]);

    // Messages the daemon queues itself carry no origin (the turn keeps the previous one).
    h.factory.reply(0, "docs done").await;
    h.mgr
        .enqueue_internal_turn_async(sid, "continue".to_owned())
        .unwrap();
    wait_for_sends(&h.factory, 3).await;
    assert_eq!(
        turn_starts(&h.store, sid).last().map(|t| t.1.clone()),
        Some(None)
    );
}

#[tokio::test]
async fn fork_from_a_message_hands_the_earlier_conversation_to_the_first_turn_only() {
    let h = harness().await;
    let main = h.session.id;
    let bot_id = h.session.bot_id;
    for text in ["alpha question", "beta answer", "gamma later"] {
        h.store
            .append_event(
                main,
                bot_id,
                EventPayload::AssistantText {
                    text: text.to_owned(),
                    thinking_duration_ms: None,
                },
            )
            .unwrap();
    }

    let fork = h.mgr.fork_session(main, "", Some(2)).unwrap();
    assert_eq!(fork.parent_id, Some(main));
    let (events, _) = h.store.events_after(fork.id, 0, 100).unwrap();
    assert!(events.iter().any(|e| matches!(
        &e.payload,
        EventPayload::SystemNotice { message } if message.contains("Forked from")
    )));
    assert!(
        events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::AssistantText { .. }))
            .all(|e| e.seq <= 2)
    );

    h.mgr
        .send_message(fork.id, Uuid::new_v4(), "next".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    let sends = wait_for_sends(&h.factory, 1).await;
    let first = &sends[0].text;
    assert!(first.contains("beta answer"), "{first}");
    assert!(!first.contains("gamma later"), "{first}");
    assert!(first.ends_with("next"), "{first}");
    assert_eq!(h.store.fork_context(fork.id).unwrap(), None);

    h.factory.reply(0, "ok").await;
    h.mgr
        .send_message(
            fork.id,
            Uuid::new_v4(),
            "again".to_owned(),
            InboxMode::Queue,
        )
        .await
        .unwrap();
    let sends = wait_for_sends(&h.factory, 2).await;
    assert_eq!(sends[1].text, "again");

    // Forking at (or after) the newest message keeps the native whole-thread fork.
    assert!(h.mgr.fork_session(main, "whole", Some(i64::MAX)).is_ok());
    assert!(h.mgr.fork_session(main, "bad", Some(0)).is_err());
}
