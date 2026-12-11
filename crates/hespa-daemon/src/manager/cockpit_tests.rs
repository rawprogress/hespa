//! Needs-You aggregation and actions, plus the WebSocket push / Mission Control flow
//! against a fake `claude` replaying a recorded permission request.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hespa_engine::claude::ClaudeEngineFactory;
use hespa_engine::replay::ReplayEngineFactory;
use hespa_proto::{
    CreateBotSpec, CreateJobSpec, FEATURE_INTERACTIVE_PROMPTS, FEATURE_NEEDS_YOU, InboxMode,
    JobRun, JobRunOutcome, KanbanWorkspaceMode, NeedsYouUrgency, PROTOCOL_VERSION, ServerFrame,
    SessionGoal,
};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::db::{CreateKanbanSpec, Store};

fn bot_spec(name: &str, dir: &Path) -> CreateBotSpec {
    // Built from JSON so new optional spec fields never break this test.
    serde_json::from_value(json!({
        "name": name,
        "engine": "claude_code",
        "workspace_path": dir.join(name).to_string_lossy(),
        "permissions": "manual",
    }))
    .unwrap()
}

fn kanban_spec(title: &str, assignee: Uuid) -> CreateKanbanSpec {
    CreateKanbanSpec {
        board: None,
        title: title.to_owned(),
        body: "body".to_owned(),
        assignee_bot_id: Some(assignee),
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::default(),
        parent_ids: Vec::new(),
        goal_mode: false,
        quality_gate_cmd: None,
        quality_gate_from_agent: false,
    }
}

fn find<'a>(snap: &'a NeedsYouSnapshot, id: &str) -> Option<&'a NeedsYouItem> {
    snap.items.iter().find(|i| i.id == id)
}

#[tokio::test]
async fn needs_you_aggregates_every_kind_sorted_and_answers_items_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("data")).unwrap());
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "test-host".to_owned(),
    );
    let (bot, main) = store.create_bot(&bot_spec("coder", tmp.path())).unwrap();

    assert!(mgr.local_needs_you().await.unwrap().items.is_empty());

    // Inbox digest + dead letter + pending proposal.
    let digest = store
        .add_postfach(bot.id, None, "Morning digest", "3 PRs merged")
        .unwrap();
    let dead = mgr
        .report_outbound_dead_letter(
            hespa_proto::ChannelKind::Telegram,
            "42",
            Some("coder"),
            "hello",
            "HTTP 403",
            5,
            Utc::now(),
        )
        .unwrap();
    let proposal = store
        .create_proposal(bot.id, None, "Prefers tabs", "said so twice")
        .unwrap();

    // Kanban: gate failure, plain block, human review, bot review (skipped), running.
    let gate = store
        .create_kanban_task(&kanban_spec("gated", bot.id))
        .unwrap();
    store
        .set_kanban_runtime_state(
            gate.id,
            KanbanStatus::Blocked,
            None,
            None,
            &[],
            1,
            Some("Quality gate `cargo test` failed"),
        )
        .unwrap();
    let blocked = store
        .create_kanban_task(&kanban_spec("stuck", bot.id))
        .unwrap();
    store
        .set_kanban_runtime_state(
            blocked.id,
            KanbanStatus::Blocked,
            Some(main.id),
            None,
            &[],
            0,
            Some("Need a decision on the schema"),
        )
        .unwrap();
    let review = store
        .create_kanban_task(&kanban_spec("review me", bot.id))
        .unwrap();
    store
        .set_kanban_runtime_state(review.id, KanbanStatus::Review, None, None, &[], 0, None)
        .unwrap();
    let mut bot_review_spec = kanban_spec("bot reviews this", bot.id);
    bot_review_spec.reviewer_bot_id = Some(bot.id);
    let bot_review = store.create_kanban_task(&bot_review_spec).unwrap();
    store
        .set_kanban_runtime_state(
            bot_review.id,
            KanbanStatus::Review,
            None,
            None,
            &[],
            0,
            None,
        )
        .unwrap();

    // Paused goal on the main session.
    let now = Utc::now();
    store
        .upsert_session_goal(&SessionGoal {
            id: Uuid::new_v4(),
            session_id: main.id,
            objective: "Ship the release".to_owned(),
            contract: hespa_proto::GoalContract::default(),
            subgoals: Vec::new(),
            quality_gates: Vec::new(),
            staged_gates: Vec::new(),
            max_turns: 10,
            turns_used: 3,
            status: GoalStatus::Paused,
            last_gate_summary: None,
            created_at: now,
            updated_at: now,
        })
        .unwrap();

    // Failed + succeeded job runs.
    let job_spec: CreateJobSpec = serde_json::from_value(json!({
        "bot_id": bot.id, "name": "nightly", "kind": "every", "spec": "3600", "prompt": "check",
    }))
    .unwrap();
    let job = store.create_job(&job_spec).unwrap();
    let failed_run = JobRun {
        id: Uuid::new_v4(),
        job_id: job.id,
        bot_id: bot.id,
        trigger: "schedule".to_owned(),
        outcome: JobRunOutcome::Failed,
        session_id: None,
        summary: "pre-check exited 1".to_owned(),
        started_at: now,
        finished_at: Some(now),
        duration_ms: Some(10),
    };
    store.insert_job_run(&failed_run).unwrap();
    store
        .insert_job_run(&JobRun {
            id: Uuid::new_v4(),
            outcome: JobRunOutcome::Succeeded,
            ..failed_run.clone()
        })
        .unwrap();

    let snap = mgr.local_needs_you().await.unwrap();
    let kinds: Vec<NeedsYouKind> = snap.items.iter().map(|i| i.kind).collect();
    assert_eq!(snap.items.len(), 8, "{kinds:?}");
    // Normal urgency (failures, blocks, paused goal) before low (review, proposal, inbox).
    let first_low = snap
        .items
        .iter()
        .position(|i| i.urgency == NeedsYouUrgency::Low)
        .unwrap();
    assert!(
        snap.items[..first_low]
            .iter()
            .all(|i| i.urgency == NeedsYouUrgency::Normal)
    );
    assert!(find(&snap, &format!("kanban:{}", bot_review.id)).is_none());

    let gate_item = find(&snap, &format!("kanban:{}", gate.id)).unwrap();
    assert_eq!(gate_item.kind, NeedsYouKind::GateFailed);
    assert_eq!(gate_item.bot_name, "coder");
    let blocked_item = find(&snap, &format!("kanban:{}", blocked.id)).unwrap();
    assert_eq!(blocked_item.kind, NeedsYouKind::KanbanBlocked);
    assert_eq!(blocked_item.session_id, Some(main.id));
    assert_eq!(
        blocked_item.actions,
        [NeedsYouActionKind::Reply, NeedsYouActionKind::Ack]
    );
    assert_eq!(
        find(&snap, &format!("kanban:{}", review.id)).unwrap().kind,
        NeedsYouKind::KanbanReview
    );
    let goal_item = find(&snap, &format!("goal:{}", main.id)).unwrap();
    assert_eq!(goal_item.kind, NeedsYouKind::GoalPaused);
    assert!(goal_item.supports(NeedsYouActionKind::Resume));
    let job_item = find(&snap, &format!("jobrun:{}", failed_run.id)).unwrap();
    assert_eq!(job_item.title, "Job failed: nightly");
    assert_eq!(
        find(&snap, &format!("inbox:{}", dead.id)).unwrap().kind,
        NeedsYouKind::DeadLetter
    );
    assert_eq!(
        find(&snap, &format!("inbox:{}", digest.id)).unwrap().kind,
        NeedsYouKind::InboxItem
    );

    // Unsupported actions and vanished items are refused.
    let err = mgr
        .needs_you_act(
            &format!("jobrun:{}", failed_run.id),
            None,
            NeedsYouAction::Resume,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not available"), "{err}");
    let err = mgr
        .needs_you_act("inbox:nope", None, NeedsYouAction::Ack)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no longer needs you"), "{err}");

    // Answers in place.
    mgr.needs_you_act(
        &format!("proposal:{}", proposal.id),
        None,
        NeedsYouAction::Approve { auto_accept: false },
    )
    .await
    .unwrap();
    assert_eq!(
        store.get_proposal(proposal.id).unwrap().status,
        hespa_proto::ProposalStatus::Approved
    );
    mgr.needs_you_act(&format!("inbox:{}", digest.id), None, NeedsYouAction::Ack)
        .await
        .unwrap();
    mgr.needs_you_act(
        &format!("jobrun:{}", failed_run.id),
        None,
        NeedsYouAction::Ack,
    )
    .await
    .unwrap();
    mgr.needs_you_act(&format!("kanban:{}", gate.id), None, NeedsYouAction::Ack)
        .await
        .unwrap();
    mgr.needs_you_act(&format!("goal:{}", main.id), None, NeedsYouAction::Ack)
        .await
        .unwrap();
    mgr.needs_you_act(
        &format!("kanban:{}", review.id),
        None,
        NeedsYouAction::Approve { auto_accept: false },
    )
    .await
    .unwrap();
    assert_eq!(
        store.get_kanban_task(review.id).unwrap().status,
        KanbanStatus::Done
    );

    let snap = mgr.local_needs_you().await.unwrap();
    let ids: Vec<&str> = snap.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids.len(),
        2,
        "only the plain block and the dead letter remain: {ids:?}"
    );
    assert!(find(&snap, &format!("kanban:{}", blocked.id)).is_some());
    assert!(find(&snap, &format!("inbox:{}", dead.id)).is_some());

    // An acknowledged card resurfaces once it changes again.
    tokio::time::sleep(Duration::from_millis(5)).await;
    store
        .set_kanban_runtime_state(
            gate.id,
            KanbanStatus::Blocked,
            None,
            None,
            &[],
            2,
            Some("Quality gate `cargo test` failed again"),
        )
        .unwrap();
    let snap = mgr.local_needs_you().await.unwrap();
    assert!(find(&snap, &format!("kanban:{}", gate.id)).is_some());
}

/// Found by the feature audit: one failed goal made the whole Needs-You queue fail
/// ("Invalid column index: 12"), and review cards whose reviewer bot stopped without a
/// verdict never showed up.
#[tokio::test]
async fn needs_you_lists_failed_goals_and_reviews_left_without_a_verdict() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("data")).unwrap());
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "test-host".to_owned(),
    );
    let (bot, main) = store.create_bot(&bot_spec("coder", tmp.path())).unwrap();
    let now = Utc::now();
    store
        .upsert_session_goal(&SessionGoal {
            id: Uuid::new_v4(),
            session_id: main.id,
            objective: "Ship the release".to_owned(),
            contract: hespa_proto::GoalContract::default(),
            subgoals: Vec::new(),
            quality_gates: vec!["cargo test".to_owned()],
            staged_gates: Vec::new(),
            max_turns: 3,
            turns_used: 3,
            status: GoalStatus::Failed,
            last_gate_summary: Some("max turns".to_owned()),
            created_at: now,
            updated_at: now,
        })
        .unwrap();
    let mut spec = kanban_spec("reviewed", bot.id);
    spec.reviewer_bot_id = Some(bot.id);
    let quiet = store.create_kanban_task(&spec).unwrap();
    store
        .set_kanban_runtime_state(quiet.id, KanbanStatus::Review, None, None, &[], 0, None)
        .unwrap();
    let noted = store
        .create_kanban_task(&kanban_spec("reviewer gave up", bot.id))
        .unwrap();
    store
        .set_kanban_runtime_state(
            noted.id,
            KanbanStatus::Review,
            None,
            None,
            &[],
            0,
            Some(crate::kanban::KANBAN_NO_VERDICT_REASON),
        )
        .unwrap();
    store
        .update_kanban_task(
            noted.id,
            &crate::db::UpdateKanbanPatch {
                reviewer_bot_id: Some(Some(bot.id)),
                ..Default::default()
            },
        )
        .unwrap();

    let snap = mgr.local_needs_you().await.unwrap();
    assert!(
        find(&snap, &format!("goal:{}", main.id)).is_some(),
        "{snap:?}"
    );
    // A reviewer bot still working: not the operator's business yet.
    assert!(find(&snap, &format!("kanban:{}", quiet.id)).is_none());
    let item = find(&snap, &format!("kanban:{}", noted.id)).unwrap();
    assert_eq!(item.kind, NeedsYouKind::KanbanReview);
    assert!(
        item.detail.contains("without recording a verdict"),
        "{item:?}"
    );
    assert!(item.supports(NeedsYouActionKind::Approve));
}

#[tokio::test]
async fn needs_you_reports_unreachable_mesh_hosts_without_failing() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("data")).unwrap());
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ReplayEngineFactory::builtin_fixture()),
        None,
        "test-host".to_owned(),
    );
    let (bot, _) = store.create_bot(&bot_spec("coder", tmp.path())).unwrap();
    store.add_postfach(bot.id, None, "Digest", "x").unwrap();
    // A closed local port: the peer is down.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    store
        .add_host("laptop", &format!("ws://127.0.0.1:{port}/ws"), None)
        .unwrap();

    let snap = mgr.needs_you(true).await.unwrap();
    assert_eq!(snap.items.len(), 1);
    assert_eq!(snap.hosts.len(), 1);
    assert_eq!(snap.hosts[0].name, "laptop");
    assert!(!snap.hosts[0].connected);
    assert!(snap.hosts[0].error.is_some());

    // Remote actions are routed to the peer (and fail cleanly while it is down).
    let err = mgr
        .needs_you_act("inbox:x", Some("laptop"), NeedsYouAction::Ack)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("mesh error"), "{err}");
}

// ---------------------------------------------------------------------------
// WebSocket flow against a fake `claude`.
// ---------------------------------------------------------------------------

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const FIXTURE: &str =
    include_str!("../../../hespa-engine/tests/fixtures/claude_2_1_340_interactive_prompts.jsonl");

/// A fake `claude` that answers the first user message with a recorded `Bash` permission
/// request and ends the turn once Hespa replies.
fn write_fake_claude(dir: &Path) -> String {
    let request = FIXTURE
        .lines()
        .find(|l| l.contains("\"tool_name\":\"Bash\"") && l.contains("mkdir -p sub/dir"))
        .unwrap();
    let req_file = dir.join("req.json");
    std::fs::write(&req_file, format!("{request}\n")).unwrap();
    let log = dir.join("responses.log");
    let script = format!(
        "#!/bin/sh\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *'\"control_response\"'*) printf '%s\\n' \"$line\" >> '{log}'\n      echo '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_ms\":1,\"result\":\"ok\"}}' ;;\n    *'\"type\":\"user\"'*) cat '{req}' ;;\n  esac\ndone\n",
        log = log.display(),
        req = req_file.display()
    );
    let path = dir.join("fake-claude");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

async fn send(ws: &mut Ws, frame: &ClientFrame) {
    let txt = serde_json::to_string(frame).unwrap();
    ws.send(Message::Text(txt.into())).await.unwrap();
}

async fn recv(ws: &mut Ws) -> ServerFrame {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for a server frame");
        match msg {
            Some(Ok(Message::Text(txt))) => {
                return serde_json::from_str(txt.as_str()).unwrap();
            }
            Some(Ok(_)) => {}
            other => panic!("websocket closed unexpectedly: {other:?}"),
        }
    }
}

async fn connect(url: &str, features: Vec<String>) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    send(
        &mut ws,
        &ClientFrame::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "cockpit-test".to_owned(),
            client_version: "0.0.0".to_owned(),
            features,
        },
    )
    .await;
    assert!(matches!(recv(&mut ws).await, ServerFrame::HelloAck { .. }));
    ws
}

/// Reads frames until `pick` matches, returning the match and every skipped frame.
async fn recv_until<T>(
    ws: &mut Ws,
    mut pick: impl FnMut(&ServerFrame) -> Option<T>,
) -> (T, Vec<ServerFrame>) {
    let mut skipped = Vec::new();
    loop {
        let frame = recv(ws).await;
        if let Some(found) = pick(&frame) {
            return (found, skipped);
        }
        skipped.push(frame);
    }
}

#[tokio::test]
async fn permission_prompt_is_pushed_listed_running_and_answered_from_needs_you() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let fake = write_fake_claude(&dir);
    let store = Arc::new(Store::open(&dir.join("data")).unwrap());
    let mgr = SessionManager::new(
        Arc::clone(&store),
        Arc::new(ClaudeEngineFactory::new(fake, None)),
        Some("2.1.340 (fake)".to_owned()),
        "test-host".to_owned(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::server::build_router(Arc::clone(&mgr));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let url = format!("ws://{addr}/ws");

    let mut modern = connect(
        &url,
        vec![
            FEATURE_NEEDS_YOU.to_owned(),
            FEATURE_INTERACTIVE_PROMPTS.to_owned(),
        ],
    )
    .await;
    let mut legacy = connect(&url, Vec::new()).await;

    send(
        &mut modern,
        &ClientFrame::CreateBot {
            spec: bot_spec("asker", &dir),
        },
    )
    .await;
    let (session_id, _) = recv_until(&mut modern, |f| match f {
        ServerFrame::BotCreated { main_session, .. } => Some(main_session.id),
        _ => None,
    })
    .await;
    send(
        &mut modern,
        &ClientFrame::SendMessage {
            session_id,
            delivery_id: Uuid::new_v4(),
            text: "make dirs".to_owned(),
            mode: InboxMode::Queue,
            attachments: Vec::new(),
            untrusted: false,
            origin: None,
        },
    )
    .await;

    // The prompt is pushed to the opted-in client.
    let (item, _) = recv_until(&mut modern, |f| match f {
        ServerFrame::NeedsYouUpdated { snapshot } => snapshot
            .items
            .iter()
            .find(|i| i.kind == NeedsYouKind::Permission)
            .cloned(),
        _ => None,
    })
    .await;
    assert_eq!(item.session_id, Some(session_id));
    assert_eq!(item.bot_name, "asker");
    assert_eq!(item.title, "Bash wants to run");
    assert_eq!(item.urgency, NeedsYouUrgency::High);
    assert!(item.supports(NeedsYouActionKind::Allow));
    assert!(item.permission.is_some());

    // Listing returns the same item; Mission Control shows the waiting turn.
    send(
        &mut modern,
        &ClientFrame::ListNeedsYou {
            include_remote: true,
        },
    )
    .await;
    let (listed, _) = recv_until(&mut modern, |f| match f {
        ServerFrame::NeedsYou { snapshot } => Some(snapshot.clone()),
        _ => None,
    })
    .await;
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].id, item.id);
    assert!(listed.hosts.is_empty());

    send(&mut modern, &ClientFrame::ListRunning).await;
    let (mission, _) = recv_until(&mut modern, |f| match f {
        ServerFrame::MissionControl { snapshot } => Some(snapshot.clone()),
        _ => None,
    })
    .await;
    assert_eq!(mission.turns.len(), 1, "{mission:?}");
    let turn = &mission.turns[0];
    assert_eq!(turn.session_id, session_id);
    assert_eq!(turn.bot_name, "asker");
    assert_eq!(turn.origin, "chat");
    assert!(turn.started_at.is_some());

    // Answer in place: the engine receives the allow and the item disappears.
    send(
        &mut modern,
        &ClientFrame::NeedsYouAct {
            item_id: item.id.clone(),
            host: None,
            action: NeedsYouAction::Allow,
        },
    )
    .await;
    let (detail, _) = recv_until(&mut modern, |f| match f {
        ServerFrame::NeedsYouActed {
            item_id, detail, ..
        } if *item_id == item.id => Some(detail.clone()),
        ServerFrame::Error { message, .. } => panic!("act failed: {message}"),
        _ => None,
    })
    .await;
    assert_eq!(detail, "Allowed.");
    recv_until(&mut modern, |f| match f {
        ServerFrame::NeedsYouUpdated { snapshot } if snapshot.items.is_empty() => Some(()),
        _ => None,
    })
    .await;
    // The daemon answers the prompt (and pushes the empty queue) as soon as the
    // response is handed to the engine's stdin; the fake engine logs it asynchronously.
    let log_path = dir.join("responses.log");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let log = loop {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.contains("\"behavior\":\"allow\"") || tokio::time::Instant::now() >= deadline {
            break log;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert!(log.contains("\"behavior\":\"allow\""), "{log}");

    // The legacy client never received a `needs_you_updated` push.
    send(&mut legacy, &ClientFrame::Ping).await;
    let ((), skipped) = recv_until(&mut legacy, |f| {
        matches!(f, ServerFrame::Pong).then_some(())
    })
    .await;
    assert!(
        !skipped
            .iter()
            .any(|f| matches!(f, ServerFrame::NeedsYouUpdated { .. })),
        "legacy client got a gated push"
    );
    server.abort();
}
