//! End-to-end tests of the session commands (`diff`, `merge`, `discard`, `pr`, `rewind`,
//! `follow`, `copy`) against a scripted in-process mock daemon: each command must resolve
//! its session reference (id prefix, title, `bot/title`, bot name) through the daemon and
//! send exactly the expected protocol frames.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use hespa_proto::{
    AuthMode, Bot, Checkpoint, ClientFrame, EngineKind, EventPayload, PROTOCOL_VERSION,
    PermissionMode, ReasoningEffort, ServerFrame, Session, SessionEvent, SessionKind,
    SessionStatus, WorktreeActionKind, WorktreeDiffFile,
};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use crate::commands_session::{
    HistoryPage, RewindTarget, history_start, parse_message_seq, run_copy, run_diff, run_follow,
    run_history, run_pr, run_rewind, run_rewind_undo, run_worktree_change,
};

const BOT: &str = "b0000000-0000-4000-8000-000000000001";
const MAIN: &str = "1a2b3c4d-0000-4000-8000-000000000001";
const FEATURE: &str = "5eed0000-0000-4000-8000-000000000002";
const CP_NEW: &str = "c0000000-0000-4000-8000-00000000000a";
const CP_OLD: &str = "c0000000-0000-4000-8000-00000000000b";

fn id(s: &str) -> Uuid {
    Uuid::parse_str(s).unwrap()
}

fn bot() -> Bot {
    Bot {
        id: id(BOT),
        name: "coder".to_owned(),
        engine: EngineKind::ClaudeCode,
        model: None,
        effort: ReasoningEffort::default(),
        auth_mode: AuthMode::default(),
        workspace_path: "/tmp/ws".to_owned(),
        persona: String::new(),
        permissions: PermissionMode::default(),
        acp: None,
        created_at: Utc::now(),
        isolated_profile: None,
    }
}

fn session(sid: &str, kind: SessionKind, title: &str, worktree: Option<&str>) -> Session {
    Session {
        id: id(sid),
        bot_id: id(BOT),
        kind,
        engine_session_id: Uuid::nil(),
        title: title.to_owned(),
        status: SessionStatus::Idle,
        parent_id: None,
        worktree_path: worktree.map(str::to_owned),
        unread_count: 0,
        parked: None,
        last_seq: 42,
        pinned: false,
        archived: false,
        context: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn checkpoint(cid: &str, seq: i64, label: &str) -> Checkpoint {
    Checkpoint {
        id: id(cid),
        session_id: id(FEATURE),
        seq,
        git_head: "abc1234".to_owned(),
        stash_ref: None,
        label: label.to_owned(),
        created_at: Utc::now(),
    }
}

/// Scripted replies of the mock daemon (catalog, diff, worktree actions, checkpoints,
/// replay). Unknown frames get no reply.
fn reply(frame: &ClientFrame) -> Vec<ServerFrame> {
    match frame {
        ClientFrame::Hello { .. } => vec![
            serde_json::from_value(serde_json::json!({
                "type": "hello_ack",
                "protocol_version": PROTOCOL_VERSION,
                "min_protocol_version": 1,
                "daemon_version": "0.0.0-test",
                "claude_version": null,
                "host_name": "mock",
            }))
            .unwrap(),
        ],
        ClientFrame::ListBots => vec![ServerFrame::Bots { bots: vec![bot()] }],
        ClientFrame::ListSessions { bot_id } => vec![ServerFrame::Sessions {
            bot_id: *bot_id,
            sessions: vec![
                session(MAIN, SessionKind::Main, "Main", None),
                session(
                    FEATURE,
                    SessionKind::Thread,
                    "Feature X",
                    Some("/tmp/wt/feature-x"),
                ),
            ],
        }],
        ClientFrame::WorktreeDiffFiles { session_id } => vec![ServerFrame::WorktreeDiffFiles {
            session_id: *session_id,
            branch: "hespa/feature-x".to_owned(),
            base_branch: "main".to_owned(),
            files: vec![WorktreeDiffFile {
                path: "src/lib.rs".to_owned(),
                status: "M".to_owned(),
                additions: 3,
                deletions: 1,
                patch: "@@ -1 +1,3 @@\n-old\n+new\n+more\n+lines\n".to_owned(),
            }],
            pr_url: None,
        }],
        ClientFrame::WorktreeAction { session_id, action } => {
            vec![ServerFrame::WorktreeActionResult {
                session_id: *session_id,
                action: *action,
                output: "done".to_owned(),
            }]
        }
        ClientFrame::OpenWorktreePr { session_id, .. } => vec![ServerFrame::WorktreePrOpened {
            session_id: *session_id,
            task_id: None,
            pr_url: "https://example.invalid/pr/1".to_owned(),
            output: String::new(),
        }],
        ClientFrame::ListCheckpoints { session_id } => vec![ServerFrame::Checkpoints {
            session_id: *session_id,
            checkpoints: vec![
                checkpoint(CP_NEW, 40, "after tests"),
                checkpoint(CP_OLD, 10, "before refactor"),
            ],
        }],
        ClientFrame::RewindCheckpoint {
            session_id,
            checkpoint_id,
        } => vec![ServerFrame::RewindResult {
            session_id: *session_id,
            checkpoint_id: *checkpoint_id,
            message: "Rewound".to_owned(),
            undo_ref: Some("refs/hespa/rewind-backups/20261211T120000.000Z".to_owned()),
        }],
        ClientFrame::PreviewRewind {
            session_id,
            checkpoint_id,
        } => vec![ServerFrame::RewindPreview {
            session_id: *session_id,
            checkpoint_id: *checkpoint_id,
            workspace: "/tmp/wt/feature-x".to_owned(),
            files: vec![WorktreeDiffFile {
                path: "src/lib.rs".to_owned(),
                status: "M".to_owned(),
                additions: 1,
                deletions: 3,
                patch: String::new(),
            }],
        }],
        ClientFrame::UndoRewind { session_id, .. } => vec![ServerFrame::RewindUndone {
            session_id: *session_id,
            message: "Undid the restore".to_owned(),
        }],
        // Two pages: the newest holds only a tool call, the one before it the reply.
        ClientFrame::LoadOlderEvents {
            session_id,
            before_seq,
            ..
        } => {
            let event = |seq, payload| SessionEvent {
                seq,
                session_id: *session_id,
                ts: Utc::now(),
                payload,
            };
            let (events, has_older) = if *before_seq > 42 {
                let call = EventPayload::ToolCall {
                    tool_use_id: "toolu_1".to_owned(),
                    tool_name: "Bash".to_owned(),
                    input: serde_json::json!({"command": "cargo test"}),
                };
                (vec![event(42, call)], true)
            } else {
                let reply = EventPayload::AssistantText {
                    text: "All green.".to_owned(),
                    thinking_duration_ms: None,
                };
                (vec![event(41, reply)], false)
            };
            vec![ServerFrame::OlderEvents {
                session_id: *session_id,
                before_seq: *before_seq,
                events,
                has_older,
            }]
        }
        ClientFrame::LoadNewerEvents {
            session_id,
            after_seq,
            ..
        } => vec![ServerFrame::NewerEvents {
            session_id: *session_id,
            after_seq: *after_seq,
            events: Vec::new(),
            has_newer: false,
        }],
        ClientFrame::LoadEventsAround {
            session_id, seq, ..
        } => vec![ServerFrame::EventsAround {
            session_id: *session_id,
            seq: *seq,
            events: Vec::new(),
            start_seq: *seq,
            has_older: true,
            has_newer: true,
            context: Vec::new(),
        }],
        ClientFrame::Subscribe { session_id, .. } => vec![ServerFrame::Replay {
            session_id: *session_id,
            events: vec![SessionEvent {
                seq: 41,
                session_id: *session_id,
                ts: Utc::now(),
                payload: EventPayload::AssistantText {
                    text: "All green.".to_owned(),
                    thinking_duration_ms: None,
                },
            }],
            pending_permissions: Vec::new(),
            window: None,
        }],
        _ => Vec::new(),
    }
}

/// One-connection mock daemon; returns its URL and the frames it received. The socket
/// closes after `close_after` client frames (the `follow` test uses this to end).
async fn mock_daemon(close_after: Option<usize>) -> (String, Arc<Mutex<Vec<ClientFrame>>>) {
    // Never read an auth token from the real data dir: point the CLI at a path that
    // holds none (it does not need to exist).
    crate::client::set_cli_data_dir(std::env::temp_dir().join("hespa-cli-mock-daemon-no-token"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let mut count = 0usize;
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let frame: ClientFrame = serde_json::from_str(text.as_str()).unwrap();
            let replies = reply(&frame);
            log.lock().unwrap().push(frame);
            count += 1;
            for r in replies {
                let json = serde_json::to_string(&r).unwrap();
                if ws.send(Message::Text(json.into())).await.is_err() {
                    return;
                }
            }
            if close_after.is_some_and(|n| count >= n) {
                let _ = ws.close(None).await;
                return;
            }
        }
    });
    (url, seen)
}

fn sent(seen: &Arc<Mutex<Vec<ClientFrame>>>) -> Vec<ClientFrame> {
    seen.lock().unwrap().clone()
}

#[tokio::test]
async fn diff_resolves_by_title_and_requests_worktree_files() -> Result<()> {
    let (url, seen) = mock_daemon(None).await;
    run_diff(&url, "feature x", false, false).await?;
    assert!(sent(&seen).iter().any(
        |f| matches!(f, ClientFrame::WorktreeDiffFiles { session_id } if *session_id == id(FEATURE))
    ));

    // A bot name resolves to its Main session, which has no worktree: clear error.
    let (url, _seen) = mock_daemon(None).await;
    let err = run_diff(&url, "coder", true, false).await.unwrap_err();
    assert!(err.to_string().contains("has no Git worktree"), "{err}");
    Ok(())
}

#[tokio::test]
async fn merge_and_discard_with_yes_send_the_worktree_action() -> Result<()> {
    for (action, reference) in [
        (WorktreeActionKind::Merge, "5eed"),
        (WorktreeActionKind::RebaseMerge, "coder/Feature X"),
        (WorktreeActionKind::Discard, FEATURE),
    ] {
        let (url, seen) = mock_daemon(None).await;
        run_worktree_change(&url, reference, action, true, true).await?;
        assert!(
            sent(&seen).iter().any(|f| matches!(
                f,
                ClientFrame::WorktreeAction { session_id, action: a }
                    if *session_id == id(FEATURE) && *a == action
            )),
            "{action:?} via {reference}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn pr_sends_title_and_body() -> Result<()> {
    let (url, seen) = mock_daemon(None).await;
    run_pr(
        &url,
        "5eed0000",
        Some("Add feature X".to_owned()),
        Some("Body".to_owned()),
        false,
    )
    .await?;
    assert!(sent(&seen).iter().any(|f| matches!(
        f,
        ClientFrame::OpenWorktreePr { session_id, title: Some(t), body: Some(b), .. }
            if *session_id == id(FEATURE) && t == "Add feature X" && b == "Body"
    )));
    Ok(())
}

#[tokio::test]
async fn rewind_lists_then_rewinds_to_the_selected_checkpoint() -> Result<()> {
    let (url, seen) = mock_daemon(None).await;
    run_rewind(&url, "feature x", None, false, false).await?;
    let frames = sent(&seen);
    assert!(
        frames
            .iter()
            .any(|f| matches!(f, ClientFrame::ListCheckpoints { .. }))
    );
    assert!(
        !frames
            .iter()
            .any(|f| matches!(f, ClientFrame::RewindCheckpoint { .. }))
    );

    let (url, seen) = mock_daemon(None).await;
    run_rewind(
        &url,
        "feature x",
        Some(RewindTarget::Checkpoint("2".to_owned())),
        true,
        true,
    )
    .await?;
    let frames = sent(&seen);
    // The preview is fetched before the restore is sent.
    let preview_at = frames.iter().position(|f| {
        matches!(
            f,
            ClientFrame::PreviewRewind { checkpoint_id, .. } if *checkpoint_id == id(CP_OLD)
        )
    });
    let rewind_at = frames.iter().position(|f| {
        matches!(
            f,
            ClientFrame::RewindCheckpoint { session_id, checkpoint_id }
                if *session_id == id(FEATURE) && *checkpoint_id == id(CP_OLD)
        )
    });
    assert!(preview_at.is_some() && rewind_at.is_some() && preview_at < rewind_at);

    let (url, seen) = mock_daemon(None).await;
    run_rewind_undo(&url, "feature x", None, true, false).await?;
    assert!(sent(&seen).iter().any(|f| matches!(
        f,
        ClientFrame::UndoRewind { session_id, backup_ref: None } if *session_id == id(FEATURE)
    )));

    let (url, _seen) = mock_daemon(None).await;
    let err = run_rewind(
        &url,
        "feature x",
        Some(RewindTarget::Checkpoint("9".to_owned())),
        true,
        false,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains('9'), "{err}");
    Ok(())
}

#[tokio::test]
async fn rewind_to_a_message_uses_the_first_checkpoint_after_it() -> Result<()> {
    // Checkpoints at #10 and #40: message #11 rewinds to the state before the turn at #40.
    let (url, seen) = mock_daemon(None).await;
    run_rewind(
        &url,
        "feature x",
        Some(RewindTarget::Message(11)),
        true,
        true,
    )
    .await?;
    assert!(sent(&seen).iter().any(|f| matches!(
        f,
        ClientFrame::RewindCheckpoint { checkpoint_id, .. } if *checkpoint_id == id(CP_NEW)
    )));

    let (url, seen) = mock_daemon(None).await;
    run_rewind(
        &url,
        "feature x",
        Some(RewindTarget::Message(3)),
        true,
        true,
    )
    .await?;
    assert!(sent(&seen).iter().any(|f| matches!(
        f,
        ClientFrame::RewindCheckpoint { checkpoint_id, .. } if *checkpoint_id == id(CP_OLD)
    )));

    let (url, _seen) = mock_daemon(None).await;
    let err = run_rewind(
        &url,
        "feature x",
        Some(RewindTarget::Message(41)),
        true,
        false,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("#41"), "{err}");
    Ok(())
}

#[test]
fn message_refs_accept_hash_prefix_and_reject_zero() {
    assert_eq!(parse_message_seq("42").ok(), Some(42));
    assert_eq!(parse_message_seq("#7").ok(), Some(7));
    assert!(parse_message_seq("0").is_err());
    assert!(parse_message_seq("abc").is_err());
}

#[tokio::test]
async fn copy_print_pages_back_until_it_finds_the_last_reply() -> Result<()> {
    let (url, seen) = mock_daemon(None).await;
    run_copy(&url, "1a2b3c", true, false).await?;
    let pages: Vec<i64> = sent(&seen)
        .iter()
        .filter_map(|f| match f {
            ClientFrame::LoadOlderEvents {
                session_id,
                before_seq,
                ..
            } if *session_id == id(MAIN) => Some(*before_seq),
            _ => None,
        })
        .collect();
    assert_eq!(
        pages,
        vec![43, 42],
        "newest page first, then the one before it"
    );
    Ok(())
}

#[tokio::test]
async fn history_prints_one_page_before_the_given_seq() -> Result<()> {
    let pages = |seen: &Arc<Mutex<Vec<ClientFrame>>>| -> Vec<(i64, u32)> {
        sent(seen)
            .iter()
            .filter_map(|f| match f {
                ClientFrame::LoadOlderEvents {
                    before_seq, limit, ..
                } => Some((*before_seq, *limit)),
                _ => None,
            })
            .collect()
    };
    let (url, seen) = mock_daemon(None).await;
    run_history(&url, "1a2b3c", 5, HistoryPage::Before(None), true).await?;
    assert_eq!(pages(&seen), vec![(43, 5)], "newest page by default");
    let (url, seen) = mock_daemon(None).await;
    run_history(&url, "1a2b3c", 5, HistoryPage::Before(Some(42)), false).await?;
    assert_eq!(pages(&seen), vec![(42, 5)]);
    Ok(())
}

#[tokio::test]
async fn history_prints_newer_pages_and_windows_around_a_seq() -> Result<()> {
    let (url, seen) = mock_daemon(None).await;
    run_history(&url, "1a2b3c", 6, HistoryPage::After(10), true).await?;
    assert!(sent(&seen).iter().any(|f| matches!(
        f,
        ClientFrame::LoadNewerEvents {
            after_seq: 10,
            limit: 6,
            ..
        }
    )));
    let (url, seen) = mock_daemon(None).await;
    run_history(&url, "1a2b3c", 7, HistoryPage::Around(20), false).await?;
    assert!(sent(&seen).iter().any(|f| matches!(
        f,
        ClientFrame::LoadEventsAround {
            seq: 20,
            radius: 4,
            ..
        }
    )));
    Ok(())
}

#[tokio::test]
async fn follow_subscribes_with_the_requested_history_window() -> Result<()> {
    // Hello, ListBots, ListSessions, Subscribe: then the mock hangs up, which ends follow.
    let (url, seen) = mock_daemon(Some(4)).await;
    let result = run_follow(&url, "feature x", 5, true).await;
    assert!(result.is_err(), "follow ends when the daemon hangs up");
    assert!(sent(&seen).iter().any(|f| matches!(
        f,
        ClientFrame::Subscribe { session_id, after_seq, .. }
            if *session_id == id(FEATURE) && *after_seq == history_start(42, 5)
    )));
    Ok(())
}
