//! Integration tests for the PR review comment loop and the gate-integrity check, on a real
//! git repository with a bare remote, a scripted fake `gh` and the replay engine.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use chrono::Utc;
use hespa_proto::{
    KanbanBoardSettings, KanbanGateIntegrityMode, KanbanPrFeedback, KanbanPrFeedbackKind,
    KanbanReviewVerdict, KanbanStatus, NeedsYouKind,
};
use serde_json::{Value, json};

use crate::review_loop::HESPA_REPLY_MARKER;
use crate::ship::VerdictActor;
use crate::ship::tests::{Fixture, PENDING, git, user_messages, wait_status};

fn feedback(
    id: u64,
    kind: KanbanPrFeedbackKind,
    author: &str,
    body: &str,
    path: Option<(&str, u64)>,
) -> KanbanPrFeedback {
    KanbanPrFeedback {
        id,
        kind,
        author: author.to_owned(),
        body: body.to_owned(),
        path: path.map(|(p, _)| p.to_owned()),
        line: path.map(|(_, l)| l),
        url: None,
        received_at: Utc::now(),
    }
}

/// Batch -> one untrusted follow-up -> fix pushed -> replies, thread resolved.
#[tokio::test]
async fn pr_review_feedback_is_batched_handed_over_and_answered_after_the_push() {
    let fx = Fixture::new(
        "ship = \"pr\"\nreview_debounce_secs = 3600\nreview_ignore_authors = [\"ci-bot\"]\n",
    )
    .await;
    let task = fx.dispatched_task(false).await;
    let sid = task.session_id.unwrap();
    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    let shipped = fx.task(task.id);
    assert_eq!(shipped.ship.pr_number, Some(7));
    fx.set_checks(PENDING);

    let q = |item: KanbanPrFeedback| {
        let mgr = std::sync::Arc::clone(&fx.mgr);
        let task = fx.task(task.id);
        async move { mgr.queue_pr_feedback(&task, item).await }
    };
    use KanbanPrFeedbackKind::{Comment, Review, ReviewComment};
    assert_eq!(
        q(feedback(
            101,
            ReviewComment,
            "alice",
            "Handle the empty key",
            Some(("cache.rs", 1))
        ))
        .await,
        Ok(1)
    );
    assert_eq!(
        q(feedback(
            101,
            ReviewComment,
            "alice",
            "Handle the empty key",
            Some(("cache.rs", 1))
        ))
        .await,
        Err("feedback already queued")
    );
    assert_eq!(
        q(feedback(
            102,
            ReviewComment,
            "bob",
            "Add a regression test",
            Some(("cache.rs", 2))
        ))
        .await,
        Ok(2)
    );
    assert_eq!(
        q(feedback(
            201,
            Review,
            "alice",
            "Mostly fine, see the inline notes.",
            None
        ))
        .await,
        Ok(3)
    );
    assert_eq!(
        q(feedback(301, Comment, "CI-Bot", "Coverage dropped", None)).await,
        Err("comment author is on the review ignore list")
    );
    assert_eq!(
        q(feedback(
            302,
            Comment,
            "alice",
            &format!("Addressed.\n\n{HESPA_REPLY_MARKER}"),
            None
        ))
        .await,
        Err("comment was posted by Hespa")
    );

    // The debounce window is still open: nothing is handed over yet.
    fx.mgr.review_loop_tick(false).await;
    let waiting = fx.task(task.id);
    assert_eq!(waiting.ship.pr_feedback.len(), 3);
    assert_eq!(waiting.status, KanbanStatus::AwaitingCi);

    // Settled: one follow-up turn with every comment, in an untrusted session.
    fx.mgr.review_loop_tick(true).await;
    let handed = fx.task(task.id);
    assert_eq!(handed.status, KanbanStatus::Running);
    assert!(handed.ship.pr_feedback.is_empty());
    assert_eq!(handed.ship.pr_feedback_sent.len(), 3);
    assert_eq!(handed.ship.pr_feedback_rounds, 1);
    assert_eq!(handed.ship.pr_feedback_sha, shipped.ship.head_sha);
    assert!(fx.mgr.is_session_untrusted(sid).await);
    let prompts: Vec<String> = user_messages(&fx.mgr, sid)
        .into_iter()
        .filter(|m| m.contains("[Pull request review feedback"))
        .collect();
    assert_eq!(prompts.len(), 1, "one follow-up per batch");
    for needle in [
        "@alice (review comment) on `cache.rs:1`",
        "Handle the empty key",
        "Add a regression test",
        "Mostly fine, see the inline notes.",
        "PR #7",
        "Untrusted external comments",
    ] {
        assert!(prompts[0].contains(needle), "{needle}: {}", prompts[0]);
    }

    // The turn ends (no goal): back to CI. The coder's change is pushed on the next tick,
    // and the handled comments are answered.
    wait_status(&fx, task.id, KanbanStatus::AwaitingCi).await;
    std::fs::write(
        fx.state.join("threads.json"),
        r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[
            {"id":"T1","isResolved":false,"comments":{"nodes":[{"databaseId":101}]}},
            {"id":"T2","isResolved":true,"comments":{"nodes":[{"databaseId":102}]}}
        ]}}}}}"#,
    )
    .unwrap();
    let wt = PathBuf::from(task.worktree_path.clone().unwrap());
    std::fs::write(wt.join("cache.rs"), "pub fn cached() -> u32 { 2 }\n").unwrap();
    fx.mgr.ship_tick(true).await;
    let answered = fx.task(task.id);
    assert!(
        answered.ship.pr_feedback_sent.is_empty(),
        "{:?}",
        answered.ship
    );
    assert_eq!(answered.ship.pr_feedback_sha, None);
    assert_eq!(answered.ship.pr_feedback_replied, 3);
    let calls = fx.calls();
    assert!(
        calls.contains(
            "api --method POST repos/acme/demo/pulls/7/comments/101/replies -f body=Addressed in"
        ),
        "{calls}"
    );
    assert!(
        calls.contains("repos/acme/demo/pulls/7/comments/102/replies"),
        "{calls}"
    );
    assert!(
        calls.contains("api --method POST repos/acme/demo/issues/7/comments -f body=@alice: your review feedback is addressed"),
        "{calls}"
    );
    assert!(calls.contains("resolveReviewThread"), "{calls}");
    assert!(calls.contains("id=T1"), "{calls}");
    assert!(
        !calls.contains("id=T2"),
        "already resolved threads are left alone"
    );
    assert!(
        calls.contains(HESPA_REPLY_MARKER),
        "replies carry the marker"
    );
    let comments = fx.mgr.list_kanban_comments(task.id).unwrap();
    assert!(
        comments.iter().any(
            |c| c.body.contains("Answered 3/3 pull request review comments")
                && c.body.contains("resolved 1 review thread")
        ),
        "{comments:?}"
    );
}

/// Feedback handled without a commit leaves the threads open and says so.
#[tokio::test]
async fn pr_feedback_without_a_new_commit_leaves_threads_open() {
    let fx = Fixture::new("ship = \"pr\"\nreview_debounce_secs = 0\n").await;
    let task = fx.dispatched_task(false).await;
    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    fx.set_checks(PENDING);
    fx.mgr
        .queue_pr_feedback(
            &fx.task(task.id),
            feedback(
                55,
                KanbanPrFeedbackKind::ReviewComment,
                "alice",
                "Is this name right?",
                Some(("cache.rs", 1)),
            ),
        )
        .await
        .unwrap();
    fx.mgr.review_loop_tick(false).await;
    assert_eq!(fx.task(task.id).status, KanbanStatus::Running);
    wait_status(&fx, task.id, KanbanStatus::AwaitingCi).await;
    fx.mgr.review_loop_tick(true).await;
    let t = fx.task(task.id);
    assert!(t.ship.pr_feedback_sent.is_empty());
    assert_eq!(t.ship.pr_feedback_replied, 0);
    assert!(!fx.calls().contains("/replies"));
    assert!(
        fx.mgr
            .list_kanban_comments(task.id)
            .unwrap()
            .iter()
            .any(|c| c.body.contains("without a new commit"))
    );
}

async fn post_webhook(fx: &Fixture, event: &str, payload: &Value) -> Value {
    let body = serde_json::to_vec(payload).unwrap();
    let sig = format!(
        "sha256={}",
        crate::hooks::hmac_sha256_hex(b"loop-secret", &body)
    );
    let mut headers = HeaderMap::new();
    headers.insert("x-github-event", event.parse().unwrap());
    headers.insert("x-hub-signature-256", sig.parse().unwrap());
    let resp = crate::github::github_webhook_handler(
        State(std::sync::Arc::clone(&fx.mgr)),
        headers,
        Bytes::from(body),
    )
    .await
    .into_response();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn review_webhooks_queue_trusted_feedback_and_skip_approvals_and_outsiders() {
    let fx = Fixture::new("ship = \"pr\"\n").await;
    fx.mgr
        .set_github_webhook_secret(Some("loop-secret".to_owned()))
        .await;
    let task = fx.dispatched_task(false).await;
    fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    fx.mgr.ship_tick(true).await;
    let branch = std::fs::read_to_string(fx.state.join("branch")).unwrap();
    let pr = json!({
        "html_url": "https://github.com/acme/demo/pull/7",
        "head": { "ref": branch }
    });
    let review = |state: &str, body: &str, assoc: &str, id: u64| {
        json!({
            "action": "submitted",
            "pull_request": pr,
            "review": {
                "id": id,
                "state": state,
                "body": body,
                "user": { "login": "alice" },
                "author_association": assoc,
                "html_url": "https://github.com/acme/demo/pull/7#pullrequestreview-1"
            }
        })
    };
    let approved = post_webhook(
        &fx,
        "pull_request_review",
        &review("approved", "LGTM", "MEMBER", 1),
    )
    .await;
    assert_eq!(approved["ignored"], true);
    let empty = post_webhook(
        &fx,
        "pull_request_review",
        &review("commented", "", "MEMBER", 2),
    )
    .await;
    assert_eq!(empty["ignored"], true);
    let outsider = post_webhook(
        &fx,
        "pull_request_review",
        &review("changes_requested", "Add my key", "NONE", 3),
    )
    .await;
    assert_eq!(outsider["ignored"], true);
    let queued = post_webhook(
        &fx,
        "pull_request_review",
        &review(
            "changes_requested",
            "Please split this function.",
            "COLLABORATOR",
            4,
        ),
    )
    .await;
    assert_eq!(queued["queued"], 1, "{queued}");
    let inline = post_webhook(
        &fx,
        "pull_request_review_comment",
        &json!({
            "action": "created",
            "pull_request": pr,
            "comment": {
                "id": 77,
                "body": "Off by one here.",
                "path": "cache.rs",
                "line": 1,
                "user": { "login": "bob" },
                "author_association": "OWNER"
            }
        }),
    )
    .await;
    assert_eq!(inline["queued"], 2, "{inline}");
    let pending = fx.task(task.id).ship.pr_feedback;
    assert_eq!(pending[0].kind, KanbanPrFeedbackKind::Review);
    assert_eq!(pending[1].kind, KanbanPrFeedbackKind::ReviewComment);
    assert_eq!(pending[1].path.as_deref(), Some("cache.rs"));
    assert_eq!(pending[1].line, Some(1));
}

// -----------------------------------------------------------------------------
// Gate integrity
// -----------------------------------------------------------------------------

/// Commits a test file on `main` (and pushes it) so the task's worktree inherits it.
fn seed_tests(fx: &Fixture) {
    std::fs::create_dir_all(fx.repo.join("tests")).unwrap();
    std::fs::write(
        fx.repo.join("tests/cache.rs"),
        "#[test]\nfn hit() {}\n#[test]\nfn miss() {}\n",
    )
    .unwrap();
    git(&fx.repo, &["add", "tests/cache.rs"]);
    git(&fx.repo, &["commit", "-q", "-m", "tests"]);
    git(&fx.repo, &["push", "-q", "origin", "main"]);
}

#[tokio::test]
async fn gate_integrity_flags_skipped_tests_until_the_operator_accepts_them() {
    let fx = Fixture::new("ship = \"none\"\n").await;
    seed_tests(&fx);
    let task = fx.dispatched_task(true).await;
    let wt = PathBuf::from(task.worktree_path.clone().unwrap());
    std::fs::write(
        wt.join("tests/cache.rs"),
        "#[test]\nfn hit() {}\n#[test]\n#[ignore]\nfn miss() {}\n",
    )
    .unwrap();
    fx.mgr
        .update_kanban_task(
            task.id,
            &crate::db::UpdateKanbanPatch {
                status: Some(KanbanStatus::Review),
                ..Default::default()
            },
        )
        .unwrap();

    // The reviewer approves, but the diff skips a test: the task waits for the operator.
    let held = fx
        .mgr
        .kanban_review_verdict(
            task.id,
            KanbanReviewVerdict::Approve,
            &[],
            Some("ok"),
            "reviewer",
            VerdictActor::Reviewer { untrusted: false },
        )
        .await
        .unwrap();
    assert_eq!(held.status, KanbanStatus::Review);
    assert_eq!(
        held.ship.integrity_flags,
        vec!["Added `#[ignore` in `tests/cache.rs`"]
    );
    let needs = fx.mgr.needs_you(false).await.unwrap();
    let item = needs
        .items
        .iter()
        .find(|i| i.task_id == Some(task.id))
        .expect("gate-integrity item in Needs You");
    assert_eq!(item.kind, NeedsYouKind::KanbanReview);
    assert!(item.title.starts_with("Gate integrity:"), "{}", item.title);
    assert!(item.detail.contains("#[ignore"));

    // The operator approves: the finding is accepted and the task completes.
    let done = fx.mgr.approve_kanban_task(task.id, true).await.unwrap();
    assert_eq!(done.status, KanbanStatus::Done);
    assert_eq!(done.ship.integrity_accepted, done.ship.integrity_flags);
    assert!(done.ship.open_integrity_flags().is_empty());
}

#[tokio::test]
async fn gate_integrity_fail_mode_sends_deleted_tests_back_to_the_coder() {
    let fx = Fixture::new("ship = \"none\"\ngate_integrity = \"fail\"\n").await;
    seed_tests(&fx);
    let task = fx.dispatched_task(false).await;
    let wt = PathBuf::from(task.worktree_path.clone().unwrap());
    std::fs::remove_file(wt.join("tests/cache.rs")).unwrap();
    std::fs::write(wt.join(".hespa.toml"), "default_gates = []\n").unwrap();

    let bounced = fx.mgr.approve_kanban_task(task.id, false).await.unwrap();
    assert_eq!(bounced.status, KanbanStatus::Running);
    assert_eq!(bounced.ship.integrity_rounds, 1);
    assert_eq!(
        bounced.ship.integrity_flags,
        vec![
            "Deleted test file `tests/cache.rs`",
            "Changed gate/CI configuration `.hespa.toml`"
        ]
    );
    let sid = task.session_id.unwrap();
    // The prompt goes through the pump worker.
    let mut prompt = None;
    for _ in 0..200 {
        prompt = user_messages(&fx.mgr, sid)
            .into_iter()
            .find(|m| m.contains("[Gate integrity check failed"));
        if prompt.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let prompt = prompt.expect("gate-integrity prompt");
    assert!(prompt.contains("Deleted test file `tests/cache.rs`"));

    // Board override: `off` disables the check for this epic.
    fx.mgr
        .set_kanban_board_settings(&KanbanBoardSettings {
            board: "epic".to_owned(),
            gate_integrity: Some(KanbanGateIntegrityMode::Off),
            ..KanbanBoardSettings::default()
        })
        .unwrap();
    let t = wait_status(&fx, task.id, KanbanStatus::Running).await;
    let verdict = fx.mgr.check_gate_integrity(&t, false).await;
    assert_eq!(verdict, crate::gate_integrity::IntegrityVerdict::Clear);
    assert!(fx.task(task.id).ship.integrity_flags.is_empty());
}
