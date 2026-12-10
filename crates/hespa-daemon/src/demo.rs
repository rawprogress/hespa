//! Demo data for `hespa daemon run --demo`: a replay daemon with bots for every engine,
//! a conversation waiting on a permission prompt, Kanban cards in several states and a
//! review waiting in Needs-You. Everything lives in the demo's own data directory.

use std::path::Path;
use std::sync::Arc;

use hespa_proto::{
    AuthMode, CreateBotSpec, EngineKind, InboxMode, KanbanStatus, KanbanWorkspaceMode,
    PermissionMode, ReasoningEffort,
};
use tracing::info;
use uuid::Uuid;

use crate::db::{CreateKanbanSpec, UpdateKanbanPatch};
use crate::manager::{ManagerError, SessionManager};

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
    info!(bots = bots.len(), "demo data seeded");
    Ok(())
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
