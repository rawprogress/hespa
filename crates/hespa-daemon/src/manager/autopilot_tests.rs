//! Autopilot resilience: rate-limit parking, turn watchdog, restart resume, staged
//! gates and worktree resources, driven through the scripted `ManualFactory` engine
//! with explicit clocks (`resume_due_parks(now)`, `watchdog_tick(now)`).

use hespa_proto::{
    AuthMode, AutopilotConfig, GateStage, GoalContract, GoalStatus, JobAction, JobDelivery,
    JobRunOutcome, JobTarget, KanbanStatus, KanbanWorkspaceMode, NeedsYouAction,
    NeedsYouActionKind, NeedsYouKind, ParkAction, PermissionMode, QualityGate, RateLimitStatus,
    ReasoningEffort, TurnUsage,
};

use super::race_tests::{ManualFactory, bot_spec, wait_for_sends, wait_until};
use super::*;

struct Rig {
    tmp: tempfile::TempDir,
    store: Arc<Store>,
    mgr: Arc<SessionManager>,
    factory: ManualFactory,
    bot_id: Uuid,
    sid: Uuid,
}

async fn rig_with(cfg: AutopilotConfig) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("ws")).unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = ManualFactory::default();
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "test-host".to_owned(),
    );
    mgr.set_autopilot_config(cfg);
    let (bot, session) = mgr.create_bot(&bot_spec(&tmp)).unwrap();
    Rig {
        tmp,
        store,
        mgr,
        factory,
        bot_id: bot.id,
        sid: session.id,
    }
}

async fn rig() -> Rig {
    rig_with(AutopilotConfig::default()).await
}

fn attach_goal(r: &Rig, gates: Vec<String>, staged: Vec<QualityGate>) {
    let mut goal = r
        .mgr
        .attach_goal_record(
            r.sid,
            "Ship the parser".to_owned(),
            GoalContract::default(),
            Vec::new(),
            gates,
            20,
            false,
        )
        .unwrap();
    if !staged.is_empty() {
        goal.staged_gates = staged;
        r.store.update_session_goal(&goal).unwrap();
    }
}

fn running_task(r: &Rig) -> Uuid {
    let task = r
        .store
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: Some("default".to_owned()),
            title: "Night task".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(r.bot_id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    r.store
        .set_kanban_runtime_state(
            task.id,
            KanbanStatus::Running,
            Some(r.sid),
            None,
            &[],
            0,
            None,
        )
        .unwrap();
    task.id
}

async fn fail_with_limit(r: &Rig, process: usize, resets_at: i64) {
    r.factory
        .emit(
            process,
            EventPayload::RateLimit {
                info: RateLimitStatus {
                    status: "rejected".to_owned(),
                    rate_limit_type: Some("five_hour".to_owned()),
                    utilization: Some(1.0),
                    resets_at: Some(resets_at),
                    ..Default::default()
                },
            },
        )
        .await;
    r.factory
        .emit(
            process,
            EventPayload::TurnComplete {
                usage: TurnUsage::default(),
                is_error: true,
                result_text: Some("You've hit your limit".to_owned()),
            },
        )
        .await;
}

async fn wait_parked(r: &Rig) -> hespa_proto::SessionPark {
    let store = Arc::clone(&r.store);
    let sid = r.sid;
    wait_until("the session is parked", || {
        let parked = store.get_session(sid).is_ok_and(|s| s.parked.is_some());
        async move { parked }
    })
    .await;
    r.store.get_session(r.sid).unwrap().parked.unwrap()
}

async fn wait_idle(r: &Rig) {
    let mgr = Arc::clone(&r.mgr);
    let sid = r.sid;
    wait_until("the turn is over", || {
        let mgr = Arc::clone(&mgr);
        async move { !mgr.warm.lock().await.get(&sid).is_some_and(|p| p.running) }
    })
    .await;
}

#[tokio::test]
async fn rate_limited_goal_turn_parks_without_consuming_turns_then_resumes() {
    let r = rig().await;
    attach_goal(&r, Vec::new(), Vec::new());
    let task_id = running_task(&r);
    r.mgr
        .dispatch_internal_turn(r.sid, "work on it".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;

    let reset = Utc::now() + chrono::Duration::hours(2);
    fail_with_limit(&r, 0, reset.timestamp()).await;
    let park = wait_parked(&r).await;
    wait_idle(&r).await;
    assert!(park.until >= reset - chrono::Duration::seconds(1));
    assert!(park.until <= reset + chrono::Duration::seconds(91));
    assert!(
        park.status_line()
            .starts_with("Waiting for rate limit reset at ")
    );

    // No goal turn and no Kanban retry was consumed; nothing else was queued.
    let goal = r.store.get_session_goal(r.sid).unwrap().unwrap();
    assert_eq!(goal.turns_used, 0);
    assert_eq!(goal.status, GoalStatus::Active);
    let task = r.store.get_kanban_task(task_id).unwrap();
    assert_eq!(task.status, KanbanStatus::Running);
    assert_eq!(task.retries, 0);
    assert!(!r.store.has_pending_inbox(r.sid).unwrap());
    let session = r.store.get_session(r.sid).unwrap();
    assert_ne!(session.status, SessionStatus::Error);
    let events = r.store.replay_events(r.sid, 0).unwrap();
    assert!(events.iter().any(|e| matches!(&e.payload,
        EventPayload::SystemNotice { message } if message.contains("Waiting for rate limit reset at"))));

    // Not yet due: nothing happens.
    assert_eq!(r.mgr.resume_due_parks(Utc::now()).await, 0);
    // Due: the parked run continues with a resume prompt and the park is lifted.
    assert_eq!(
        r.mgr
            .resume_due_parks(park.until + chrono::Duration::seconds(1))
            .await,
        1
    );
    let sends = wait_for_sends(&r.factory, 2).await;
    assert!(
        sends[1].text.contains("resumed after rate limit"),
        "{}",
        sends[1].text
    );
    assert!(sends[1].text.contains("Ship the parser"));
    assert!(r.store.get_session(r.sid).unwrap().parked.is_none());

    // A second limit parks again — still no retry consumed (today two limits = Blocked).
    fail_with_limit(&r, 0, (Utc::now() + chrono::Duration::hours(1)).timestamp()).await;
    wait_parked(&r).await;
    let task = r.store.get_kanban_task(task_id).unwrap();
    assert_eq!(task.status, KanbanStatus::Running);
    assert_eq!(task.retries, 0);
    assert_eq!(
        r.store.get_session_goal(r.sid).unwrap().unwrap().turns_used,
        0
    );
}

#[tokio::test]
async fn rate_limits_of_plain_chat_turns_and_disabled_sit_out_are_not_parked() {
    let r = rig().await;
    r.mgr
        .dispatch_internal_turn(r.sid, "hello".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    fail_with_limit(&r, 0, Utc::now().timestamp() + 600).await;
    wait_idle(&r).await;
    assert!(r.store.get_session(r.sid).unwrap().parked.is_none());

    let r = rig_with(AutopilotConfig {
        sit_out_rate_limits: false,
        ..AutopilotConfig::default()
    })
    .await;
    let task_id = running_task(&r);
    r.mgr
        .dispatch_internal_turn(r.sid, "work".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    fail_with_limit(&r, 0, Utc::now().timestamp() + 600).await;
    let store = Arc::clone(&r.store);
    wait_until("the retry is consumed", || {
        let retries = store
            .get_kanban_task(task_id)
            .map(|t| t.retries)
            .unwrap_or(0);
        async move { retries == 1 }
    })
    .await;
    assert!(r.store.get_session(r.sid).unwrap().parked.is_none());
}

#[tokio::test]
async fn watchdog_interrupts_stalled_autonomous_turn_and_escalates_repeated_stalls() {
    let r = rig_with(AutopilotConfig {
        turn_stall_minutes: 1,
        max_stall_retries: 1,
        ..AutopilotConfig::default()
    })
    .await;
    attach_goal(&r, Vec::new(), Vec::new());
    let task_id = running_task(&r);
    r.mgr
        .dispatch_internal_turn(r.sid, "long work".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;

    // Recent activity: nothing fires.
    assert_eq!(r.mgr.watchdog_tick(Instant::now()).await, 0);
    // Silent for longer than the stall timeout: interrupt + queued continuation.
    let later = Instant::now() + Duration::from_secs(120);
    assert_eq!(r.mgr.watchdog_tick(later).await, 1);
    assert_eq!(r.mgr.watchdog_tick(later).await, 0, "fires once per turn");
    assert!(r.store.has_pending_inbox(r.sid).unwrap());
    // The engine acknowledges the interrupt.
    r.factory
        .emit(
            0,
            EventPayload::TurnComplete {
                usage: TurnUsage::default(),
                is_error: true,
                result_text: Some("Interrupted".to_owned()),
            },
        )
        .await;
    let sends = wait_for_sends(&r.factory, 2).await;
    assert!(
        sends[1].text.contains("turn watchdog (1/1)"),
        "{}",
        sends[1].text
    );
    // The interrupted turn consumed neither a goal turn nor a retry.
    assert_eq!(
        r.store.get_session_goal(r.sid).unwrap().unwrap().turns_used,
        0
    );
    let task = r.store.get_kanban_task(task_id).unwrap();
    assert_eq!((task.status, task.retries), (KanbanStatus::Running, 0));

    // The continuation stalls too: escalate to the inbox, block the task, pause the goal.
    let later = Instant::now() + Duration::from_secs(120);
    assert_eq!(r.mgr.watchdog_tick(later).await, 1);
    let task = r.store.get_kanban_task(task_id).unwrap();
    assert_eq!(task.status, KanbanStatus::Blocked);
    assert_eq!(task.retries, 0);
    assert_eq!(
        r.store.get_session_goal(r.sid).unwrap().unwrap().status,
        GoalStatus::Paused
    );
    let inbox = r.mgr.list_postfach(false).unwrap();
    assert!(
        inbox
            .iter()
            .any(|i| i.title.contains("Autonomous run stalled"))
    );
    assert!(!r.store.has_pending_inbox(r.sid).unwrap());
}

#[tokio::test]
async fn watchdog_ignores_interactive_turns_unless_configured() {
    let r = rig_with(AutopilotConfig {
        turn_stall_minutes: 1,
        ..AutopilotConfig::default()
    })
    .await;
    let delivery = Uuid::new_v4();
    r.mgr.attended_deliveries.lock().await.insert(delivery);
    r.mgr
        .send_message(r.sid, delivery, "hi".to_owned(), InboxMode::Queue)
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    let later = Instant::now() + Duration::from_secs(600);
    assert_eq!(r.mgr.watchdog_tick(later).await, 0);

    let mut cfg = r.mgr.autopilot_config();
    cfg.bots.insert(
        "racer".to_owned(),
        hespa_proto::AutopilotBotOverride {
            turn_stall_minutes: Some(5),
            watchdog_interactive: Some(true),
        },
    );
    r.mgr.set_autopilot_config(cfg);
    // The per-bot override raises the timeout to 5 minutes...
    assert_eq!(
        r.mgr
            .watchdog_tick(Instant::now() + Duration::from_secs(120))
            .await,
        0
    );
    // ...and opts its interactive turns in.
    assert_eq!(r.mgr.watchdog_tick(later).await, 1);
}

/// Seeds a running Kanban task whose session was mid-turn when the daemon died.
fn seed_interrupted_task(data_dir: &Path) -> (Uuid, Uuid) {
    let store = Store::open(data_dir).unwrap();
    let ws = data_dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let (bot, main) = store
        .create_bot(&CreateBotSpec {
            acp: None,
            name: "night".to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: ws.to_string_lossy().into_owned(),
            persona: String::new(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::BypassPermissions,
        })
        .unwrap();
    store
        .enqueue_inbox(main.id, Uuid::new_v4(), "work", InboxMode::Queue, &[])
        .unwrap();
    store.claim_next_inbox(main.id).unwrap().unwrap();
    store
        .update_session_status(main.id, SessionStatus::Running)
        .unwrap();
    let task = store
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: Some("default".to_owned()),
            title: "Overnight refactor".to_owned(),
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
    store
        .set_kanban_runtime_state(
            task.id,
            KanbanStatus::Running,
            Some(main.id),
            None,
            &[],
            0,
            None,
        )
        .unwrap();
    (main.id, task.id)
}

fn pending_count(store: &Store, sid: Uuid) -> i64 {
    store
        .lock_conn()
        .query_row(
            "SELECT COUNT(*) FROM inbox WHERE session_id = ?1 AND status = 'pending'",
            rusqlite::params![sid.to_string()],
            |row| row.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn restart_resumes_running_task_idempotently_and_blocks_after_max_resumes() {
    let tmp = tempfile::tempdir().unwrap();
    let (sid, task_id) = seed_interrupted_task(tmp.path());

    // Boot with the default config (resume on), before startup completes.
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let factory = ManualFactory::default();
    let mgr = SessionManager::new_awaiting_startup(
        Arc::clone(&store),
        Arc::new(factory.clone()),
        None,
        "test-host".to_owned(),
    );
    mgr.set_autopilot_config(AutopilotConfig {
        max_restart_resumes: 2,
        ..AutopilotConfig::default()
    });
    let boot = crate::autopilot::BootRecovery {
        interrupted: Vec::new(),
        running_kanban: vec![task_id],
    };
    mgr.complete_startup();
    let sends = wait_for_sends(&factory, 1).await;
    assert!(
        sends[0].text.contains("resumed after restart"),
        "{}",
        sends[0].text
    );
    assert!(sends[0].text.contains("Overnight refactor"));
    let task = store.get_kanban_task(task_id).unwrap();
    assert_eq!(task.status, KanbanStatus::Running);
    assert!(
        store
            .list_kanban_comments(task_id)
            .unwrap()
            .iter()
            .any(|c| c.body.contains("sent a continuation prompt (resume 1/2)"))
    );
    assert_eq!(store.restart_resumes(sid).unwrap(), 1);

    // Applying the same recovery again while a continuation is queued adds nothing.
    store
        .enqueue_inbox(sid, Uuid::new_v4(), "queued", InboxMode::Queue, &[])
        .unwrap();
    let before = pending_count(&store, sid);
    mgr.autopilot_set_boot_recovery(boot.clone());
    mgr.apply_boot_recovery();
    assert_eq!(pending_count(&store, sid), before);
    assert_eq!(store.restart_resumes(sid).unwrap(), 1);
    drop(mgr);

    // A second restart mid-turn resumes once more (2/2)...
    store
        .lock_conn()
        .execute("DELETE FROM inbox WHERE status = 'pending'", [])
        .unwrap();
    let mgr2 = SessionManager::new_awaiting_startup(
        Arc::clone(&store),
        Arc::new(ManualFactory::default()),
        None,
        "test-host".to_owned(),
    );
    mgr2.set_autopilot_config(AutopilotConfig {
        max_restart_resumes: 2,
        ..AutopilotConfig::default()
    });
    mgr2.apply_boot_recovery();
    assert_eq!(store.restart_resumes(sid).unwrap(), 2);
    assert_eq!(pending_count(&store, sid), 1);
    drop(mgr2);

    // ...and the third consecutive restart blocks the task instead of looping.
    store
        .lock_conn()
        .execute("DELETE FROM inbox WHERE status = 'pending'", [])
        .unwrap();
    let mgr3 = SessionManager::new_awaiting_startup(
        Arc::clone(&store),
        Arc::new(ManualFactory::default()),
        None,
        "test-host".to_owned(),
    );
    mgr3.set_autopilot_config(AutopilotConfig {
        max_restart_resumes: 2,
        ..AutopilotConfig::default()
    });
    mgr3.apply_boot_recovery();
    let task = store.get_kanban_task(task_id).unwrap();
    assert_eq!(task.status, KanbanStatus::Blocked);
    assert!(
        task.last_error
            .unwrap_or_default()
            .contains("already resumed 2 times")
    );
    assert_eq!(pending_count(&store, sid), 0);
}

#[tokio::test]
async fn successful_turn_resets_the_restart_resume_counter() {
    let r = rig().await;
    r.store.set_restart_resumes(r.sid, 2).unwrap();
    r.mgr
        .dispatch_internal_turn(r.sid, "go".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    r.factory.reply(0, "done").await;
    let store = Arc::clone(&r.store);
    let sid = r.sid;
    wait_until("the counter resets", || {
        let n = store.restart_resumes(sid).unwrap_or(9);
        async move { n == 0 }
    })
    .await;
}

#[tokio::test]
async fn final_gates_run_only_when_the_agent_declares_completion() {
    let r = rig().await;
    attach_goal(
        &r,
        vec!["true".to_owned()],
        vec![QualityGate {
            cmd: "echo 'final suite: 1 failed' >&2; exit 1".to_owned(),
            timeout_secs: Some(30),
            stage: GateStage::Final,
        }],
    );
    r.mgr
        .dispatch_internal_turn(r.sid, "start".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    // A normal turn: only the turn gate runs, so the continuation carries no failure.
    r.factory.reply(0, "progress").await;
    let sends = wait_for_sends(&r.factory, 2).await;
    assert!(
        !sends[1].text.contains("Quality Gate Failure"),
        "{}",
        sends[1].text
    );
    assert!(
        sends[1]
            .text
            .contains("final: runs when you declare completion")
    );
    // Declaring completion runs the final gate, which refuses it.
    r.factory.reply(0, "All done.\nGOAL_COMPLETE").await;
    let sends = wait_for_sends(&r.factory, 3).await;
    assert!(
        sends[2].text.contains("Quality Gate Failure"),
        "{}",
        sends[2].text
    );
    assert!(
        sends[2]
            .text
            .contains("exit code 1:\nfinal suite: 1 failed"),
        "{}",
        sends[2].text
    );
    let goal = r.store.get_session_goal(r.sid).unwrap().unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
}

#[tokio::test]
async fn kanban_goal_combines_task_gate_with_repository_gates() {
    let r = rig().await;
    let ws = r.tmp.path().join("ws");
    std::fs::write(
        ws.join(".hespa.toml"),
        r#"
default_gates = ["true"]

[[gates]]
cmd = "test -n \"$HESPA_PORT\" || true"
stage = "final"
timeout_secs = 120
"#,
    )
    .unwrap();
    let task = r
        .mgr
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: Some("gates".to_owned()),
            title: "Gated".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(r.bot_id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            parent_ids: Vec::new(),
            goal_mode: true,
            quality_gate_cmd: Some("echo task-gate".to_owned()),
            quality_gate_from_agent: false,
        })
        .unwrap();
    crate::kanban::dispatch_ready_tasks(&r.mgr, Some("gates"))
        .await
        .unwrap();
    let task = r.store.get_kanban_task(task.id).unwrap();
    let sid = task.session_id.unwrap();
    let goal = r.store.get_session_goal(sid).unwrap().unwrap();
    assert_eq!(goal.quality_gates, vec!["echo task-gate"]);
    let labels: Vec<String> = goal.all_gates().iter().map(QualityGate::label).collect();
    assert_eq!(
        labels,
        vec![
            "echo task-gate",
            "true",
            "test -n \"$HESPA_PORT\" || true [final, 120s]",
        ]
    );
    let sends = wait_for_sends(&r.factory, 1).await;
    assert!(
        sends[0]
            .text
            .contains("final: runs when you declare completion")
    );
}

#[tokio::test]
async fn worktree_sessions_get_their_port_block_and_preview_runs() {
    let r = rig().await;
    let wt = r
        .tmp
        .path()
        .join("ws")
        .join(".hespa-worktrees")
        .join("feat-a-12345678");
    std::fs::create_dir_all(&wt).unwrap();
    let thread = r
        .mgr
        .create_thread_with_id_and_worktree(
            Uuid::new_v4(),
            r.bot_id,
            "feat a",
            Some(&wt.to_string_lossy()),
        )
        .unwrap();
    r.mgr
        .dispatch_internal_turn(thread.id, "build".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    let launch = r.factory.launches().await.pop().unwrap();
    let get = |k: &str| {
        launch
            .extra_env
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(get("HESPA_PORT").as_deref(), Some("20000"));
    assert_eq!(get("PORT_BASE").as_deref(), Some("20000"));
    assert_eq!(
        get("COMPOSE_PROJECT_NAME").as_deref(),
        Some("hespa_feat_a_12345678")
    );
    assert_eq!(get("HESPA_DB_SUFFIX").as_deref(), Some("_feat_a_12345678"));

    // A second worktree gets the next block.
    let wt2 = r.tmp.path().join("wt-b");
    std::fs::create_dir_all(&wt2).unwrap();
    let env2 = r.mgr.worktree_env(&wt2);
    assert!(env2.contains(&("HESPA_PORT".to_owned(), "20010".to_owned())));

    // `preview_cmd` really runs, in the background, with the worktree's port.
    let repo = r.tmp.path().join("ws");
    std::fs::write(
        repo.join(".hespa.toml"),
        "preview_cmd = \"echo $HESPA_PORT > preview.port; sleep 30\"\n",
    )
    .unwrap();
    let notice = r
        .mgr
        .start_worktree_preview(r.bot_id, &repo, &wt, false)
        .await
        .unwrap();
    assert!(notice.contains("started on port 20000"), "{notice}");
    let port_file = wt.join("preview.port");
    wait_until("the preview wrote its port", || {
        let ok = std::fs::read_to_string(&port_file).is_ok_and(|s| s.trim() == "20000");
        async move { ok }
    })
    .await;
    let key = wt.to_string_lossy().into_owned();
    assert!(r.mgr.worktree_preview_running(&key));
    // Starting it again is a no-op.
    assert!(
        r.mgr
            .start_worktree_preview(r.bot_id, &repo, &wt, false)
            .await
            .is_none()
    );
    // Tainted sessions on a permission-gated host refuse the agent-authored preview.
    let other = r.tmp.path().join("wt-c");
    std::fs::create_dir_all(&other).unwrap();
    let mut spec = bot_spec(&r.tmp);
    spec.name = "gated".to_owned();
    spec.permissions = PermissionMode::Manual;
    let (gated, _) = r.mgr.create_bot(&spec).unwrap();
    let refused = r
        .mgr
        .start_worktree_preview(gated.id, &repo, &other, true)
        .await
        .unwrap();
    assert!(refused.contains("Refused"), "{refused}");
    // Releasing the worktree stops the preview and frees the port block.
    r.mgr.release_worktree_resources(&key);
    assert!(!r.mgr.worktree_preview_running(&key));
    let wt3 = r.tmp.path().join("wt-d");
    std::fs::create_dir_all(&wt3).unwrap();
    assert!(
        r.mgr
            .worktree_env(&wt3)
            .contains(&("HESPA_PORT".to_owned(), "20000".to_owned()))
    );
}

#[tokio::test]
async fn rate_limit_parked_job_run_survives_a_restart_and_finishes_after_resume() {
    let r = rig().await;
    let job = r
        .store
        .create_job(&hespa_proto::CreateJobSpec {
            bot_id: r.bot_id,
            name: "nightly".to_owned(),
            kind: hespa_proto::JobKind::Webhook,
            spec: "nightly".to_owned(),
            prompt: "Run the nightly check".to_owned(),
            target: JobTarget::Main,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: hespa_proto::QuotaPolicy::Run,
            action: JobAction::default(),
            delivery: JobDelivery::InboxAlways,
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
        .unwrap();
    let run = r.mgr.run_job_now(job.id).await.unwrap();
    assert_eq!(run.session_id, Some(r.sid));
    wait_for_sends(&r.factory, 1).await;
    fail_with_limit(&r, 0, Utc::now().timestamp() + 3600).await;
    let park = wait_parked(&r).await;
    wait_idle(&r).await;
    assert_eq!(r.store.list_parked_job_runs().unwrap().len(), 1);
    drop(r.mgr);

    // The daemon restarts while the run waits: the run stays open and parked.
    let factory = ManualFactory::default();
    let mgr = SessionManager::new(
        Arc::clone(&r.store),
        Arc::new(factory.clone()),
        None,
        "test-host".to_owned(),
    );
    let job_run = |store: &Store| {
        store
            .list_job_runs(Some(job.id), 10)
            .unwrap()
            .into_iter()
            .find(|x| x.id == run.id)
            .unwrap()
    };
    assert_eq!(job_run(&r.store).outcome, JobRunOutcome::Running);

    assert_eq!(
        mgr.resume_due_parks(park.until + chrono::Duration::seconds(1))
            .await,
        1
    );
    assert!(r.store.list_parked_job_runs().unwrap().is_empty());
    let sends = wait_for_sends(&factory, 1).await;
    assert!(
        sends[0].text.contains("resumed after rate limit"),
        "{}",
        sends[0].text
    );
    factory.reply(0, "Nightly check passed.").await;
    let store = Arc::clone(&r.store);
    wait_until("the job run finishes", || {
        let done = job_run(&store).outcome == JobRunOutcome::Succeeded;
        async move { done }
    })
    .await;
}

#[tokio::test]
async fn stale_parked_job_rows_are_dropped_on_boot() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("ws")).unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let (bot, main) = store.create_bot(&bot_spec(&tmp)).unwrap();
    store
        .save_parked_job_run(&crate::db::ParkedJobRunRow {
            session_id: main.id,
            run_id: Uuid::new_v4(),
            job_id: None,
            job_name: "nightly".to_owned(),
            bot_id: bot.id,
            delivery: JobDelivery::Silent,
            started_at: Utc::now(),
            nothing_to_do: false,
            nothing_to_do_reason: None,
            thread_done_summary: None,
        })
        .unwrap();
    // The session is not parked (e.g. a person continued it): the row is stale.
    let _mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ManualFactory::default()),
        None,
        "test-host".to_owned(),
    );
    assert!(store.list_parked_job_runs().unwrap().is_empty());
}

// ---------------------------------------------------------------- cockpit integration

fn items_for(snapshot: &hespa_proto::NeedsYouSnapshot, sid: Uuid) -> Vec<NeedsYouKind> {
    snapshot
        .items
        .iter()
        .filter(|i| i.session_id == Some(sid))
        .map(|i| i.kind)
        .collect()
}

#[tokio::test]
async fn mission_control_lists_waiting_runs_and_resume_now_continues_them() {
    let r = rig().await;
    attach_goal(&r, Vec::new(), Vec::new());
    let task_id = running_task(&r);
    r.mgr
        .dispatch_internal_turn(r.sid, "work".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    fail_with_limit(&r, 0, Utc::now().timestamp() + 7200).await;
    let park = wait_parked(&r).await;
    wait_idle(&r).await;

    let mission = r.mgr.mission_control().await.unwrap();
    assert_eq!(mission.waiting.len(), 1);
    let waiting = &mission.waiting[0];
    assert_eq!(waiting.session_id, r.sid);
    assert_eq!(waiting.origin, "kanban");
    assert_eq!(waiting.title, "Night task");
    assert_eq!(waiting.task_id, Some(task_id));
    assert_eq!(waiting.park, park);
    assert!(waiting.waiting_label().starts_with("waiting until "));
    assert!(mission.total() >= 1);

    let detail = r.mgr.park_act(r.sid, ParkAction::ResumeNow).await.unwrap();
    assert!(detail.contains("Resumed"), "{detail}");
    let sends = wait_for_sends(&r.factory, 2).await;
    assert!(sends[1].text.contains("resumed after rate limit"));
    assert!(r.store.get_session(r.sid).unwrap().parked.is_none());
    assert!(r.mgr.mission_control().await.unwrap().waiting.is_empty());
    // Acting on a session that no longer waits is refused.
    assert!(r.mgr.park_act(r.sid, ParkAction::Cancel).await.is_err());
}

#[tokio::test]
async fn mission_control_lists_cards_awaiting_ci_with_their_pr_and_checks() {
    let r = rig().await;
    let task_id = running_task(&r);
    r.store
        .set_kanban_runtime_state(
            task_id,
            KanbanStatus::AwaitingCi,
            Some(r.sid),
            None,
            &[],
            0,
            None,
        )
        .unwrap();
    r.store
        .set_kanban_pr_url(task_id, "https://example.com/acme/app/pull/7")
        .unwrap();
    r.store
        .set_kanban_ship_state(
            task_id,
            &hespa_proto::KanbanShipState {
                pr_number: Some(7),
                ci: hespa_proto::KanbanCiState::Pending,
                pending_checks: vec!["build".to_owned()],
                ci_fix_rounds: 2,
                checked_at: Some(Utc::now()),
                ..Default::default()
            },
        )
        .unwrap();

    let mission = r.mgr.mission_control().await.unwrap();
    assert!(
        mission.kanban.is_empty(),
        "awaiting_ci is not a running card"
    );
    assert_eq!(mission.shipping.len(), 1);
    let row = &mission.shipping[0];
    assert_eq!(row.task_id, task_id);
    assert_eq!(row.title, "Night task");
    assert_eq!(row.session_id, Some(r.sid));
    assert_eq!(
        row.pr_url.as_deref(),
        Some("https://example.com/acme/app/pull/7")
    );
    assert_eq!(row.pr_label(), "#7");
    assert_eq!(row.ci_round(), 3);
    assert_eq!(row.checks_label(), "pending (1)");
    assert!(!row.bot_name.is_empty());
    assert!(mission.total() >= 1);
}

#[tokio::test]
async fn cancelling_a_wait_blocks_the_card_pauses_the_goal_and_fails_the_job_run() {
    let r = rig().await;
    attach_goal(&r, Vec::new(), Vec::new());
    let task_id = running_task(&r);
    r.mgr
        .dispatch_internal_turn(r.sid, "work".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    fail_with_limit(&r, 0, Utc::now().timestamp() + 7200).await;
    wait_parked(&r).await;
    wait_idle(&r).await;

    r.mgr.park_act(r.sid, ParkAction::Cancel).await.unwrap();
    assert!(r.store.get_session(r.sid).unwrap().parked.is_none());
    let task = r.store.get_kanban_task(task_id).unwrap();
    assert_eq!(task.status, KanbanStatus::Blocked);
    assert!(task.last_error.unwrap_or_default().contains("cancelled"));
    assert_eq!(
        r.store.get_session_goal(r.sid).unwrap().unwrap().status,
        GoalStatus::Paused
    );
    // Nothing resumes it later.
    assert_eq!(
        r.mgr
            .resume_due_parks(Utc::now() + chrono::Duration::hours(3))
            .await,
        0
    );
    let needs = r.mgr.local_needs_you().await.unwrap();
    assert!(items_for(&needs, r.sid).contains(&NeedsYouKind::KanbanBlocked));
}

#[tokio::test]
async fn watchdog_escalation_is_one_stalled_needs_you_item_that_resumes_the_run() {
    let r = rig_with(AutopilotConfig {
        turn_stall_minutes: 1,
        max_stall_retries: 0,
        ..AutopilotConfig::default()
    })
    .await;
    attach_goal(&r, Vec::new(), Vec::new());
    let task_id = running_task(&r);
    r.mgr
        .dispatch_internal_turn(r.sid, "long work".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    assert_eq!(
        r.mgr
            .watchdog_tick(Instant::now() + Duration::from_secs(120))
            .await,
        1
    );
    r.factory
        .emit(
            0,
            EventPayload::TurnComplete {
                usage: TurnUsage::default(),
                is_error: true,
                result_text: Some("Interrupted".to_owned()),
            },
        )
        .await;
    wait_idle(&r).await;
    assert_eq!(
        r.store.get_kanban_task(task_id).unwrap().status,
        KanbanStatus::Blocked
    );

    // One item instead of Blocked + Goal paused + Inbox.
    let needs = r.mgr.local_needs_you().await.unwrap();
    assert_eq!(items_for(&needs, r.sid), vec![NeedsYouKind::RunStalled]);
    let item = needs
        .items
        .iter()
        .find(|i| i.kind == NeedsYouKind::RunStalled)
        .unwrap();
    assert_eq!(item.id, format!("autopilot:{}", r.sid));
    assert_eq!(item.title, "Stalled: Night task");
    assert_eq!(item.task_id, Some(task_id));
    assert!(item.detail.contains("Turn watchdog"));
    assert_eq!(
        item.actions,
        vec![
            NeedsYouActionKind::Resume,
            NeedsYouActionKind::Reply,
            NeedsYouActionKind::Ack
        ]
    );

    let detail = r
        .mgr
        .needs_you_act(&item.id, None, NeedsYouAction::Resume)
        .await
        .unwrap();
    assert_eq!(detail, "Card resumed.");
    assert_eq!(
        r.store.get_kanban_task(task_id).unwrap().status,
        KanbanStatus::Running
    );
    assert!(r.store.autopilot_stop(r.sid).unwrap().is_none());
    wait_for_sends(&r.factory, 2).await;
    let needs = r.mgr.local_needs_you().await.unwrap();
    assert!(!items_for(&needs, r.sid).contains(&NeedsYouKind::RunStalled));
}

#[tokio::test]
async fn exhausted_restart_resumes_show_as_restart_loop_items() {
    // A Kanban card: blocked, one Restart-loop item.
    let r = rig().await;
    let task_id = running_task(&r);
    r.store.set_restart_resumes(r.sid, 3).unwrap();
    r.mgr
        .autopilot_set_boot_recovery(crate::autopilot::BootRecovery {
            interrupted: Vec::new(),
            running_kanban: vec![task_id],
        });
    r.mgr.apply_boot_recovery();
    assert_eq!(
        r.store.get_kanban_task(task_id).unwrap().status,
        KanbanStatus::Blocked
    );
    let needs = r.mgr.local_needs_you().await.unwrap();
    assert_eq!(
        items_for(&needs, r.sid),
        vec![NeedsYouKind::ResumeExhausted]
    );
    let item = needs
        .items
        .iter()
        .find(|i| i.session_id == Some(r.sid))
        .unwrap();
    assert!(item.title.starts_with("Restart loop: Night task"));
    assert!(item.detail.contains("already resumed 3 times"));

    // A goal without a card: paused instead of silently stuck, and resumable.
    let r = rig().await;
    attach_goal(&r, Vec::new(), Vec::new());
    r.store.set_restart_resumes(r.sid, 3).unwrap();
    r.mgr
        .autopilot_set_boot_recovery(crate::autopilot::BootRecovery::default());
    r.mgr.apply_boot_recovery();
    assert_eq!(
        r.store.get_session_goal(r.sid).unwrap().unwrap().status,
        GoalStatus::Paused
    );
    let needs = r.mgr.local_needs_you().await.unwrap();
    assert_eq!(
        items_for(&needs, r.sid),
        vec![NeedsYouKind::ResumeExhausted]
    );
    let item = needs
        .items
        .iter()
        .find(|i| i.session_id == Some(r.sid))
        .unwrap();
    assert_eq!(
        item.actions,
        vec![NeedsYouActionKind::Resume, NeedsYouActionKind::Ack]
    );
    // Ack hides it (until it changes again).
    r.mgr
        .needs_you_act(&item.id, None, NeedsYouAction::Ack)
        .await
        .unwrap();
    let needs = r.mgr.local_needs_you().await.unwrap();
    assert!(items_for(&needs, r.sid).is_empty());
    assert_eq!(r.store.restart_resumes(r.sid).unwrap(), 3);
}

/// Found by the feature audit: a card whose agent ended its turn without
/// `kanban_complete` / `kanban_request_review` / `kanban_block` stayed *Running* forever.
#[tokio::test]
async fn idle_turn_end_blocks_a_running_card_without_a_goal() {
    let r = rig().await;
    let task_id = running_task(&r);
    r.mgr
        .dispatch_internal_turn(r.sid, "work the card".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    r.factory.reply(0, "I looked at it.").await;
    let store = Arc::clone(&r.store);
    wait_until("the card is blocked", || {
        let blocked = store
            .get_kanban_task(task_id)
            .is_ok_and(|t| t.status == KanbanStatus::Blocked);
        async move { blocked }
    })
    .await;
    let task = r.store.get_kanban_task(task_id).unwrap();
    assert_eq!(
        task.last_error.as_deref(),
        Some(crate::kanban::KANBAN_IDLE_TURN_REASON)
    );
    let snapshot = r.mgr.local_needs_you().await.unwrap();
    assert!(
        snapshot
            .items
            .iter()
            .any(|i| i.id == format!("kanban:{task_id}") && i.kind == NeedsYouKind::KanbanBlocked)
    );
}

/// A card with an active goal is moved by the goal, not by the idle check.
#[tokio::test]
async fn idle_turn_end_leaves_goal_cards_to_the_goal() {
    let r = rig().await;
    let task_id = running_task(&r);
    attach_goal(&r, Vec::new(), Vec::new());
    r.mgr
        .dispatch_internal_turn(r.sid, "work the card".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    r.factory.reply(0, "Still going.").await;
    wait_for_sends(&r.factory, 2).await;
    assert_eq!(
        r.store.get_kanban_task(task_id).unwrap().status,
        KanbanStatus::Running
    );
}

/// Found by the feature audit: moving a running card back to To do (or deleting it) left
/// its turn and goal running, and the re-dispatch ran a second copy next to it.
#[tokio::test]
async fn moving_a_running_card_out_stops_its_turn_and_goal() {
    let r = rig().await;
    let task_id = running_task(&r);
    attach_goal(&r, Vec::new(), Vec::new());
    r.mgr
        .dispatch_internal_turn(r.sid, "work the card".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    r.mgr
        .operator_update_kanban_task(
            task_id,
            &crate::db::UpdateKanbanPatch {
                status: Some(KanbanStatus::Todo),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(r.store.get_session_goal(r.sid).unwrap().is_none());
    assert_eq!(r.factory.interrupts().await, 1);

    // Delete of a running card stops it too.
    let other = running_task(&r);
    attach_goal(&r, Vec::new(), Vec::new());
    r.mgr.operator_delete_kanban_task(other).await.unwrap();
    assert!(r.store.get_session_goal(r.sid).unwrap().is_none());
    assert!(r.store.get_kanban_task(other).is_err());
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// Found by the feature audit: every retry of a worktree task created a new worktree and
/// session, so the retry started from scratch and old worktrees piled up.
#[tokio::test]
async fn retrying_a_worktree_task_continues_in_its_worktree() {
    let r = rig().await;
    let ws = r.tmp.path().join("ws");
    git(&ws, &["init", "-q", "-b", "main"]);
    std::fs::write(ws.join("README.md"), "hi\n").unwrap();
    git(&ws, &["add", "."]);
    git(
        &ws,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ],
    );
    let task = r
        .mgr
        .create_kanban_task(&crate::db::CreateKanbanSpec {
            board: Some("retry".to_owned()),
            title: "Retry me".to_owned(),
            body: String::new(),
            assignee_bot_id: Some(r.bot_id),
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::Worktree,
            parent_ids: Vec::new(),
            goal_mode: false,
            quality_gate_cmd: None,
            quality_gate_from_agent: false,
        })
        .unwrap();
    crate::kanban::dispatch_ready_tasks(&r.mgr, Some("retry"))
        .await
        .unwrap();
    let first = r.store.get_kanban_task(task.id).unwrap();
    let (sid, wt) = (
        first.session_id.unwrap(),
        first.worktree_path.clone().unwrap(),
    );
    wait_for_sends(&r.factory, 1).await;
    std::fs::write(Path::new(&wt).join("progress.txt"), "half done\n").unwrap();

    // The turn fails: the card goes back to Ready for another attempt.
    r.factory
        .emit(
            0,
            EventPayload::TurnComplete {
                usage: TurnUsage::default(),
                is_error: true,
                result_text: Some("engine crashed".to_owned()),
            },
        )
        .await;
    // The card goes back to Ready and is dispatched again (by the daemon's dispatch
    // loop or the explicit call below).
    let store = Arc::clone(&r.store);
    let id = task.id;
    wait_until("the card is ready again", || {
        let retried = store.get_kanban_task(id).is_ok_and(|t| t.retries == 1);
        async move { retried }
    })
    .await;
    crate::kanban::dispatch_ready_tasks(&r.mgr, Some("retry"))
        .await
        .unwrap();
    let second = r.store.get_kanban_task(task.id).unwrap();
    assert_eq!(second.status, KanbanStatus::Running);
    assert_eq!(second.session_id, Some(sid));
    assert_eq!(second.worktree_path.as_deref(), Some(wt.as_str()));
    assert!(Path::new(&wt).join("progress.txt").exists());
    let sends = wait_for_sends(&r.factory, 2).await;
    assert!(sends[1].text.contains("earlier changes are still there"));
    let worktrees = std::fs::read_dir(ws.join(".hespa-worktrees"))
        .unwrap()
        .count();
    assert_eq!(worktrees, 1);
}

/// Found by the feature audit: the `tool_post` hook payload had only the tool call id, so a
/// hook could not tell which tool finished.
#[tokio::test]
async fn tool_post_hooks_receive_the_tool_name() {
    let r = rig().await;
    let out = r.tmp.path().join("tool_post.json");
    r.store
        .upsert_hook(&hespa_proto::HookConfig {
            id: "post".to_owned(),
            name: "post".to_owned(),
            enabled: true,
            events: vec![hespa_proto::HookEvent::ToolPost],
            action: hespa_proto::HookAction::Shell {
                command: format!("cat > '{}'", out.display()),
                timeout_secs: 5,
                fail_open: true,
            },
        })
        .unwrap();
    r.mgr
        .dispatch_internal_turn(r.sid, "run the tests".to_owned())
        .await
        .unwrap();
    wait_for_sends(&r.factory, 1).await;
    r.factory
        .emit(
            0,
            EventPayload::ToolCall {
                tool_use_id: "toolu_7".to_owned(),
                tool_name: "Bash".to_owned(),
                input: serde_json::json!({ "command": "cargo test" }),
            },
        )
        .await;
    r.factory
        .emit(
            0,
            EventPayload::ToolResult {
                tool_use_id: "toolu_7".to_owned(),
                content: "ok".to_owned(),
                is_error: false,
            },
        )
        .await;
    r.factory.reply(0, "done").await;
    let file = out.clone();
    wait_until("the tool_post hook ran", || {
        let done = std::fs::read_to_string(&file).is_ok_and(|s| s.contains("toolu_7"));
        async move { done }
    })
    .await;
    let payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(payload["event"], "tool_post");
    assert_eq!(payload["data"]["tool_name"], "Bash");
    assert_eq!(payload["data"]["is_error"], false);
}
