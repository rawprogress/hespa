//! Per-engine quota snapshots: stream merges, on-demand refresh, persistence across a
//! restart, listing order and the post-turn background refresh.

use std::sync::atomic::AtomicUsize;

use async_trait::async_trait;
use hespa_engine::EngineHealth;
use hespa_engine::replay::ReplayEngineFactory;
use hespa_proto::{
    EngineQuota, QuotaSource, QuotaStatus, QuotaWindow, RateLimitStatus, ReasoningEffort,
};

use super::race_tests::{bot_spec, wait_until};
use super::*;

/// Replays the built-in fixture for turns; Codex quota reads succeed, Antigravity reads
/// fail, other engines have no read call.
#[derive(Clone, Default)]
struct QuotaFactory {
    reads: Arc<AtomicUsize>,
}

#[async_trait]
impl EngineFactory for QuotaFactory {
    async fn spawn(
        &self,
        config: LaunchConfig,
    ) -> Result<(Box<dyn EngineHandle>, mpsc::Receiver<EventPayload>), EngineError> {
        ReplayEngineFactory::builtin_fixture().spawn(config).await
    }

    async fn check_health(&self) -> Result<EngineHealth, EngineError> {
        ReplayEngineFactory::builtin_fixture().check_health().await
    }

    fn can_read_quota(&self, engine: EngineKind) -> bool {
        matches!(engine, EngineKind::Codex | EngineKind::Antigravity)
    }

    async fn read_quota(&self, engine: EngineKind) -> Result<Option<EngineQuota>, EngineError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        match engine {
            EngineKind::Codex => Ok(Some(EngineQuota {
                engine,
                account: Some("plus".to_owned()),
                windows: vec![QuotaWindow {
                    key: "codex:primary".to_owned(),
                    label: "5-hour".to_owned(),
                    used_pct: Some(91.0),
                    resets_at: Some(Utc::now().timestamp() + 3_600),
                    ..QuotaWindow::default()
                }],
                ..EngineQuota::default()
            })),
            EngineKind::Antigravity => Err(EngineError::Quota("please run agy login".to_owned())),
            _ => Ok(None),
        }
    }
}

fn availability(engine: EngineKind) -> EngineAvailability {
    EngineAvailability {
        engine,
        available: true,
        version: Some("1".to_owned()),
        logged_in: true,
        models: Vec::new(),
        acp_presets: Vec::new(),
    }
}

fn claude_update(used: f64) -> RateLimitStatus {
    RateLimitStatus {
        status: "allowed".to_owned(),
        windows: vec![
            QuotaWindow {
                key: "five_hour".to_owned(),
                label: "5-hour".to_owned(),
                used_pct: Some(used),
                resets_at: Some(Utc::now().timestamp() + 600),
                ..QuotaWindow::default()
            },
            QuotaWindow {
                key: "seven_day_opus".to_owned(),
                label: "Opus weekly".to_owned(),
                used_pct: Some(12.0),
                resets_at: Some(Utc::now().timestamp() + 86_400),
                ..QuotaWindow::default()
            },
        ],
        ..RateLimitStatus::default()
    }
}

#[tokio::test]
async fn quota_stats_list_every_engine_with_its_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = QuotaFactory::default();
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "t".to_owned(),
    );
    mgr.set_engines(
        [
            EngineKind::ClaudeCode,
            EngineKind::Codex,
            EngineKind::Gemini,
            EngineKind::Antigravity,
        ]
        .into_iter()
        .map(availability)
        .collect(),
    )
    .await;
    let (bot, _) = mgr.create_bot(&bot_spec(&tmp)).unwrap();

    mgr.observe_rate_limit(bot.id, &claude_update(42.0)).await;
    mgr.refresh_engine_quotas().await;
    assert_eq!(
        factory.reads.load(Ordering::SeqCst),
        2,
        "codex + antigravity"
    );

    let stats = mgr.quota_stats().await.unwrap();
    let kinds: Vec<EngineKind> = stats.engines.iter().map(|e| e.engine).collect();
    assert_eq!(
        kinds,
        [
            EngineKind::ClaudeCode,
            EngineKind::Codex,
            EngineKind::Gemini,
            EngineKind::Antigravity
        ],
        "installed engines in a fixed order; ACP is not installed"
    );

    let claude = &stats.engines[0];
    assert!(claude.reported && !claude.can_refresh);
    assert_eq!(claude.status, QuotaStatus::Ok);
    assert_eq!(claude.windows.len(), 2);
    assert!(
        claude
            .windows
            .iter()
            .all(|w| w.source == QuotaSource::Stream)
    );

    let codex = &stats.engines[1];
    assert!(codex.can_refresh);
    assert_eq!(codex.account.as_deref(), Some("plus"));
    assert_eq!(
        codex.status,
        QuotaStatus::Near,
        "91% is at or above the near-limit threshold"
    );
    assert_eq!(codex.windows[0].source, QuotaSource::Read);

    let gemini = &stats.engines[2];
    assert!(
        !gemini.reported,
        "Gemini CLI has no official limits surface"
    );
    assert!(gemini.windows.is_empty());

    let agy = &stats.engines[3];
    assert_eq!(
        agy.error.as_deref(),
        Some("engine quota read failed: please run agy login")
    );
    assert_eq!(agy.status, QuotaStatus::Unknown);
}

#[tokio::test]
async fn snapshots_survive_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    {
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let mgr = SessionManager::new(
            Arc::clone(&store),
            Arc::new(QuotaFactory::default()),
            None,
            "t".to_owned(),
        );
        let (bot, _) = mgr.create_bot(&bot_spec(&tmp)).unwrap();
        mgr.observe_rate_limit(bot.id, &claude_update(55.0)).await;
        mgr.refresh_engine_quotas().await;
    }
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(QuotaFactory::default()),
        None,
        "t".to_owned(),
    );
    let engines = mgr.engine_quotas().await;
    let claude = engines
        .iter()
        .find(|e| e.engine == EngineKind::ClaudeCode)
        .unwrap();
    assert_eq!(
        claude
            .windows
            .iter()
            .find(|w| w.key == "five_hour")
            .unwrap()
            .used_pct,
        Some(55.0)
    );
    assert!(engines.iter().any(|e| e.engine == EngineKind::Codex));
    assert_eq!(mgr.engine_quota_pct(EngineKind::Codex).await, Some(91.0));
}

#[tokio::test]
async fn turns_of_engines_with_a_read_call_refresh_in_the_background_once() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = QuotaFactory::default();
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "t".to_owned(),
    );
    let (claude_bot, _) = mgr.create_bot(&bot_spec(&tmp)).unwrap();
    let (codex_bot, _) = mgr
        .create_bot(&CreateBotSpec {
            name: "codex".to_owned(),
            engine: EngineKind::Codex,
            effort: ReasoningEffort::Default,
            ..bot_spec(&tmp)
        })
        .unwrap();

    mgr.maybe_refresh_quota_after_turn(claude_bot.id);
    mgr.maybe_refresh_quota_after_turn(codex_bot.id);
    let reads = Arc::clone(&factory.reads);
    wait_until("the codex quota is read", || {
        let reads = Arc::clone(&reads);
        async move { reads.load(Ordering::SeqCst) == 1 }
    })
    .await;
    wait_until("the reading is stored", || {
        let mgr = Arc::clone(&mgr);
        async move { mgr.engine_quota_pct(EngineKind::Codex).await.is_some() }
    })
    .await;

    // A second turn shortly after does not read again.
    mgr.maybe_refresh_quota_after_turn(codex_bot.id);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(factory.reads.load(Ordering::SeqCst), 1);
    assert_eq!(mgr.engine_quota_pct(EngineKind::Codex).await, Some(91.0));
    assert_eq!(mgr.engine_quota_pct(EngineKind::ClaudeCode).await, None);
}
