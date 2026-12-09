//! Session/turn race regression tests driven by a manually controlled engine.
//!
//! `ManualFactory` spawns fake engine processes whose events, exit, and spawn timing
//! are scripted by the test, so interleavings that are rare with a real CLI become
//! deterministic.

use std::future::Future;

use async_trait::async_trait;
use hespa_engine::{EngineCapabilities, EngineHealth};
use hespa_proto::{AuthMode, PermissionMode, ReasoningEffort, TurnUsage};
use tokio::sync::oneshot;

use super::*;

#[derive(Debug, Clone)]
struct Sent {
    process: usize,
    delivery_id: Uuid,
    text: String,
}

#[derive(Default)]
struct ManualState {
    launches: Vec<LaunchConfig>,
    procs: Vec<Option<mpsc::Sender<EventPayload>>>,
    sends: Vec<Sent>,
    fail_spawns: usize,
    hold_spawn: Option<oneshot::Receiver<()>>,
}

#[derive(Clone, Default)]
struct ManualFactory {
    state: Arc<Mutex<ManualState>>,
}

impl ManualFactory {
    async fn emit(&self, process: usize, payload: EventPayload) {
        let tx = self.state.lock().await.procs[process].clone();
        tx.expect("process already exited")
            .send(payload)
            .await
            .expect("reader loop gone");
    }

    async fn reply(&self, process: usize, text: &str) {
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

    async fn sends(&self) -> Vec<Sent> {
        self.state.lock().await.sends.clone()
    }

    async fn launches(&self) -> Vec<LaunchConfig> {
        self.state.lock().await.launches.clone()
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

async fn wait_until<F, Fut>(what: &str, mut check: F)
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

fn bot_spec(tmp: &tempfile::TempDir) -> CreateBotSpec {
    CreateBotSpec {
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
