//! Demo data for `hespa daemon run --demo`: a replay daemon with bots for every engine,
//! a conversation waiting on a permission prompt, Kanban cards in several states, a
//! review waiting in Needs-You, memory facts, a routine, Inbox items, a shared knowledge
//! doc and a small read-only knowledge vault ([`DEMO_VAULT_DIR`]). Everything lives in the
//! demo's own data directory.

use std::path::Path;
use std::sync::Arc;

use hespa_proto::{
    AuthMode, CreateBotSpec, CreateJobSpec, EngineKind, EngineQuota, EpistemicState, InboxMode,
    JobAction, JobDelivery, JobKind, JobTarget, KanbanStatus, KanbanWorkspaceMode, PermissionMode,
    QuotaPolicy, QuotaSource, QuotaWindow, ReasoningEffort, RememberFactSpec,
};
use tracing::info;
use uuid::Uuid;

use crate::db::{CreateKanbanSpec, UpdateKanbanPatch};
use crate::manager::{ManagerError, SessionManager};

/// Folder (inside the demo data directory) of the demo's read-only knowledge vault; the
/// demo daemon points `[knowledge] vault_path` at it.
pub const DEMO_VAULT_DIR: &str = "vault";

/// Notes in the demo vault: (relative path, content).
const DEMO_VAULT_NOTES: &[(&str, &str)] = &[
    (
        "Projects/Rate limiter.md",
        "# Rate limiter\n\nToken bucket per API key: burst 20, refill 5/s.\nOwner: platform team.\n",
    ),
    (
        "Runbooks/Key rotation.md",
        "# Key rotation\n\n1. Drain the worker pool.\n2. Rotate the signing key.\n3. Restart workers.\n",
    ),
];

/// Bots created by the demo: (name, engine, persona).
const DEMO_BOTS: &[(&str, EngineKind, &str)] = &[
    (
        "claude-dev",
        EngineKind::ClaudeCode,
        "Careful Rust and TypeScript engineer.",
    ),
    (
        "codex-dev",
        EngineKind::Codex,
        "Pragmatic coder; small, tested patches.",
    ),
    (
        "gemini-research",
        EngineKind::Gemini,
        "Explores codebases and writes summaries.",
    ),
];

/// Seeds the demo data once (no-op when bots already exist).
pub async fn seed_demo(mgr: &Arc<SessionManager>, root: &Path) -> Result<(), ManagerError> {
    if !mgr.list_bots()?.is_empty() {
        return Ok(());
    }
    let mut bots = Vec::new();
    for (name, engine, persona) in DEMO_BOTS {
        let workspace = root.join("workspaces").join(name);
        std::fs::create_dir_all(workspace.join("src")).map_err(ManagerError::Io)?;
        std::fs::write(
            workspace.join("src/handler.rs"),
            "pub fn handle(input: &str) -> Result<Reply> {\n    let parsed = parse(input)?;\n    Ok(reply(parsed))\n}\n",
        )
        .map_err(ManagerError::Io)?;
        let (bot, main) = mgr.create_bot(&CreateBotSpec {
            acp: None,
            name: (*name).to_owned(),
            engine: *engine,
            workspace_path: workspace.to_string_lossy().into_owned(),
            persona: (*persona).to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        })?;
        bots.push((bot, main));
    }
    seed_demo_quotas(mgr).await;
    let Some((claude, claude_main)) = bots.first().cloned() else {
        return Ok(());
    };
    let codex = bots.get(1).map(|(b, _)| b.id);

    // A conversation that stops at an edit permission (Needs-You + diff in the timeline).
    mgr.send_message(
        claude_main.id,
        Uuid::new_v4(),
        "Validate empty input in the request handler".to_owned(),
        InboxMode::Queue,
    )
    .await?;
    // A plan review waiting in a second thread.
    let plan_thread = mgr.create_thread(claude.id, "Rate limiter")?;
    mgr.send_message(
        plan_thread.id,
        Uuid::new_v4(),
        "Plan a rate limiter for the public API".to_owned(),
        InboxMode::Queue,
    )
    .await?;

    // Kanban cards in several columns.
    let card = |title: &str, body: &str, parents: Vec<Uuid>| CreateKanbanSpec {
        board: None,
        title: title.to_owned(),
        body: body.to_owned(),
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::BotCwd,
        parent_ids: parents,
        goal_mode: false,
        quality_gate_cmd: None,
        quality_gate_from_agent: false,
    };
    let schema = mgr.create_kanban_task(&card(
        "Add rate_limits migration",
        "Table keyed by token with a sliding window.",
        Vec::new(),
    ))?;
    let middleware = mgr.create_kanban_task(&CreateKanbanSpec {
        assignee_bot_id: codex,
        ..card(
            "Limiter middleware",
            "Count requests per token; 429 with Retry-After.",
            vec![schema.id],
        )
    })?;
    mgr.create_kanban_task(&card(
        "Document the limits",
        "README section with the default quotas.",
        vec![middleware.id],
    ))?;
    let review = mgr.create_kanban_task(&CreateKanbanSpec {
        assignee_bot_id: Some(claude.id),
        ..card(
            "Validate empty input",
            "Reject empty requests with Error::EmptyInput.",
            Vec::new(),
        )
    })?;
    for (id, status) in [
        (review.id, KanbanStatus::Review),
        (schema.id, KanbanStatus::Done),
    ] {
        mgr.update_kanban_task(
            id,
            &UpdateKanbanPatch {
                status: Some(status),
                ..UpdateKanbanPatch::default()
            },
        )?;
    }
    // The review card shows the autopilot's PR feedback loop and a gate-integrity flag.
    mgr.save_ship(review.id, |s| {
        s.pr_number = Some(42);
        s.pr_feedback = vec![hespa_proto::KanbanPrFeedback {
            id: 1,
            kind: hespa_proto::KanbanPrFeedbackKind::ReviewComment,
            author: "maintainer".to_owned(),
            body: "Return the error before allocating the buffer.".to_owned(),
            path: Some("src/input.rs".to_owned()),
            line: Some(18),
            url: None,
            received_at: chrono::Utc::now(),
        }];
        s.pr_feedback_rounds = 1;
        s.pr_feedback_replied = 2;
        s.integrity_flags = vec!["Added `#[ignore` in `tests/input.rs`".to_owned()];
    })?;
    seed_workspace_data(mgr, root, claude.id, claude_main.id)?;
    info!(bots = bots.len(), "demo data seeded");
    Ok(())
}

/// Memory facts, a routine, Inbox items, a shared knowledge doc and the vault notes.
fn seed_workspace_data(
    mgr: &Arc<SessionManager>,
    root: &Path,
    bot_id: Uuid,
    main_id: Uuid,
) -> Result<(), ManagerError> {
    for (rel, content) in DEMO_VAULT_NOTES {
        let path = root.join(DEMO_VAULT_DIR).join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(ManagerError::Io)?;
        }
        std::fs::write(path, content).map_err(ManagerError::Io)?;
    }
    mgr.save_knowledge(
        "api-conventions",
        "# API conventions\n\n- Errors are `{ code, message }` JSON.\n- Rate-limited requests get `429` with `Retry-After`.\n",
        true,
    )?;

    // The second fact was learned in the main conversation (shows a source link).
    for (bot, subject, predicate, object, epistemic, source) in [
        (
            None,
            "deploy",
            "target_region",
            "eu-central-1",
            EpistemicState::Confirmed,
            None,
        ),
        (
            Some(bot_id),
            "api",
            "error_format",
            "code + message JSON",
            EpistemicState::Confirmed,
            Some(main_id),
        ),
        (
            Some(bot_id),
            "rate_limiter",
            "algorithm",
            "token bucket",
            EpistemicState::Inferred,
            None,
        ),
    ] {
        mgr.remember_memory(&RememberFactSpec {
            bot_id: bot,
            subject: subject.to_owned(),
            predicate: predicate.to_owned(),
            object: object.to_owned(),
            valid_from: None,
            source_session_id: source,
            source_seq: source.map(|_| 1),
            epistemic,
            base_salience: None,
        })?;
    }

    mgr.create_job(&CreateJobSpec {
        bot_id,
        name: "Weekday dependency audit".to_owned(),
        kind: JobKind::Cron,
        spec: "0 8 * * 1-5".to_owned(),
        prompt: "Check for outdated or vulnerable dependencies and summarize.".to_owned(),
        target: JobTarget::Thread,
        active_hours: None,
        idle_only: false,
        pre_check_cmd: None,
        quota_policy: QuotaPolicy::Run,
        action: JobAction::BotPrompt,
        delivery: JobDelivery::InboxOnOutput,
        use_local_tz: true,
        timezone: None,
        deliver_to: Vec::new(),
    })?;

    mgr.add_postfach(
        bot_id,
        Some(main_id),
        "Nightly build green",
        "All 412 tests passed in 3m 12s.",
    )?;
    mgr.add_postfach(
        bot_id,
        None,
        "Dependency audit",
        "2 minor updates available; no known vulnerabilities.",
    )?;
    Ok(())
}

/// Usage-limit snapshots for the Quota view: Claude (stream), Codex (read, near its
/// limit) and Antigravity (read). Gemini stays "not reported by this engine".
pub async fn seed_demo_quotas(mgr: &Arc<SessionManager>) {
    let now = chrono::Utc::now().timestamp();
    let window =
        |key: &str, label: &str, used: f64, resets_in: i64, source: QuotaSource| QuotaWindow {
            key: key.to_owned(),
            label: label.to_owned(),
            used_pct: Some(used),
            resets_at: Some(now + resets_in),
            limited: used >= 100.0,
            source,
            observed_at: now - 120,
            stale: false,
        };
    let snapshots = [
        EngineQuota {
            engine: EngineKind::ClaudeCode,
            windows: vec![
                window("five_hour", "5-hour", 38.0, 2 * 3_600, QuotaSource::Stream),
                window("seven_day", "weekly", 24.0, 3 * 86_400, QuotaSource::Stream),
                window(
                    "seven_day_opus",
                    "Opus weekly",
                    61.0,
                    3 * 86_400,
                    QuotaSource::Stream,
                ),
            ],
            ..EngineQuota::default()
        },
        EngineQuota {
            engine: EngineKind::Codex,
            account: Some("plus".to_owned()),
            windows: vec![
                window("codex:primary", "5-hour", 84.0, 3_000, QuotaSource::Read),
                window(
                    "codex:secondary",
                    "weekly",
                    47.0,
                    4 * 86_400,
                    QuotaSource::Read,
                ),
            ],
            ..EngineQuota::default()
        },
        EngineQuota {
            engine: EngineKind::Antigravity,
            windows: vec![
                window(
                    "gemini-5h",
                    "Gemini Models 5-hour",
                    12.0,
                    4 * 3_600,
                    QuotaSource::Read,
                ),
                window(
                    "gemini-weekly",
                    "Gemini Models weekly",
                    57.0,
                    2 * 86_400,
                    QuotaSource::Read,
                ),
            ],
            ..EngineQuota::default()
        },
    ];
    for quota in snapshots {
        mgr.set_engine_quota(quota).await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use hespa_engine::scenario::ScenarioEngineFactory;
    use hespa_proto::NeedsYouKind;

    use super::*;
    use crate::db::Store;

    #[tokio::test]
    async fn demo_seed_creates_bots_conversations_cards_and_needs_you_items() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&tmp.path().join("data")).unwrap());
        let mgr = SessionManager::new(
            store,
            Arc::new(ScenarioEngineFactory::load("builtin:demo").unwrap()),
            None,
            "test".to_owned(),
        );
        seed_demo(&mgr, tmp.path()).await.unwrap();
        // Idempotent.
        seed_demo(&mgr, tmp.path()).await.unwrap();
        assert_eq!(mgr.list_bots().unwrap().len(), DEMO_BOTS.len());
        assert_eq!(mgr.store.list_kanban_tasks(None).unwrap().len(), 4);
        assert_eq!(mgr.list_jobs(None).unwrap().len(), 1);
        assert_eq!(mgr.list_postfach(true).unwrap().len(), 2);
        mgr.set_knowledge_vault(Some(&tmp.path().join(DEMO_VAULT_DIR).to_string_lossy()));
        let docs = mgr.list_knowledge().unwrap();
        assert!(docs.iter().any(|d| d.name == "api-conventions"), "{docs:?}");
        assert_eq!(
            docs.iter()
                .filter(|d| d.name.starts_with(hespa_proto::KNOWLEDGE_VAULT_PREFIX))
                .count(),
            DEMO_VAULT_NOTES.len()
        );

        let mut kinds = Vec::new();
        for _ in 0..200 {
            let snap = mgr.needs_you(false).await.unwrap();
            kinds = snap.items.iter().map(|i| i.kind).collect::<Vec<_>>();
            if kinds.contains(&NeedsYouKind::Permission)
                && kinds.contains(&NeedsYouKind::PlanReview)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(kinds.contains(&NeedsYouKind::Permission), "{kinds:?}");
        assert!(kinds.contains(&NeedsYouKind::PlanReview), "{kinds:?}");
        assert!(kinds.contains(&NeedsYouKind::KanbanReview), "{kinds:?}");
    }
}
