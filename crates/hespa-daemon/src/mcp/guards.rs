use super::*;

/// Tools a session may call while it carries the untrusted taint (it has ingested
/// webhook / GitHub content). This is an allowlist: any tool not listed here, including
/// every tool added in the future, is denied by default. Everything allowed is either
/// read-only, scoped to the caller's own task, or gated by shell quality gates.
/// `thread_open` is allowed because the child thread inherits the taint.
pub(super) const UNTRUSTED_ALLOWED_TOOLS: &[&str] = &[
    "thread_open",
    "thread_done",
    "nothing_to_do",
    "history_search",
    "knowledge_search",
    "knowledge_read",
    "knowledge_list",
    "memory_recall",
    "memory_history",
    "bot_list",
    "schedule_list",
    "kanban_list",
    "kanban_show",
    "kanban_comment",
    "kanban_block",
    "kanban_request_review",
    "kanban_review_verdict",
    "goal_status",
    "goal_complete",
    "playbook_list",
    "playbook_search",
    "playbook_read",
    "job_scratch_read",
    "evolution_status",
    "evolution_archive_list",
];

pub(super) fn untrusted_tool_allowed(tool_name: &str) -> bool {
    UNTRUSTED_ALLOWED_TOOLS.contains(&tool_name)
}

pub(super) const CROSS_BOT_DISABLED_NOTE: &str = "Note: cross-bot access is disabled (`allow_cross_bot_history = false`); showing only this bot.\n";

/// Resolves the bot scope for read tools that accept `all_bots`.
///
/// Cross-bot reads (`history_search`, `schedule_list`, `evolution_status`) are an
/// operator opt-in (`allow_cross_bot_history = true`) and never available to tainted
/// sessions. Returns the scope (`None` = all bots) and a note to prepend when an
/// `all_bots` request was narrowed to the calling bot.
pub(super) fn cross_bot_scope(
    manager: &SessionManager,
    ctx: &McpSessionContext,
    args: &Value,
    untrusted: bool,
) -> (Option<Uuid>, &'static str) {
    let all_bots = args
        .get("all_bots")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !all_bots {
        return (Some(ctx.bot_id), "");
    }
    if !untrusted && manager.allow_cross_bot_history() {
        (None, "")
    } else {
        (Some(ctx.bot_id), CROSS_BOT_DISABLED_NOTE)
    }
}

pub(super) fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string argument `{key}`"))
}

/// A sandboxed bot may only create child bots whose workspace is either a brand-new
/// directory or lies inside its own workspace. Otherwise the child's container would
/// bind-mount an arbitrary existing host directory (e.g. `$HOME`), escaping the sandbox.
pub(super) fn check_sandboxed_child_workspace(
    caller_workspace: &str,
    requested: &str,
) -> Result<(), String> {
    let requested_path = std::path::Path::new(requested);
    if !requested_path.is_absolute() {
        return Err("workspace_path must be an absolute path".to_owned());
    }
    if !requested_path.exists() {
        return Ok(());
    }
    let canon_requested = std::fs::canonicalize(requested_path)
        .map_err(|e| format!("cannot resolve workspace_path: {e}"))?;
    let canon_caller = std::fs::canonicalize(caller_workspace)
        .map_err(|e| format!("cannot resolve caller workspace: {e}"))?;
    if canon_requested.starts_with(&canon_caller) {
        Ok(())
    } else {
        Err(format!(
            "sandboxed bots may only create bots in a new directory or inside their own workspace (`{caller_workspace}`)"
        ))
    }
}

/// Completion rules for MCP `kanban_complete`, so a coder can't skip its own checks:
/// - a task with a reviewer is completed only by the reviewer, and only while in `Review`
///   (the coder hands off with `goal_complete` / `kanban_request_review`);
/// - a task with quality gates (goal mode or `quality_gate_cmd`) is finished by the coder
///   through `goal_complete`, which runs the gates first.
pub(super) fn check_kanban_complete_allowed(
    task: &hespa_proto::KanbanTask,
    caller_bot: Uuid,
    caller_session: Uuid,
) -> Result<(), String> {
    let is_reviewer =
        task.reviewer_bot_id == Some(caller_bot) && task.session_id != Some(caller_session);
    if task.reviewer_bot_id.is_some() {
        if !is_reviewer {
            return Err(
                "This task has a reviewer: hand it off with `goal_complete` (runs the quality gates) or `kanban_request_review`. Only the reviewer can mark it Done."
                    .to_owned(),
            );
        }
        if task.status != KanbanStatus::Review {
            return Err(format!(
                "The reviewer can complete this task only while it is in review (current status: {:?}).",
                task.status
            ));
        }
        return Ok(());
    }
    let has_gates = task.goal_mode
        || task
            .quality_gate_cmd
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
    if has_gates {
        return Err(
            "This task has quality gates: finish it with `goal_complete`, which runs them before the task is marked Done."
                .to_owned(),
        );
    }
    Ok(())
}

/// Only the task's reviewer, from a session other than the coder's, may record a verdict,
/// and only while the task is in review.
pub(super) fn check_kanban_verdict_allowed(
    task: &hespa_proto::KanbanTask,
    caller_bot: Uuid,
    caller_session: Uuid,
) -> Result<(), String> {
    if task.reviewer_bot_id != Some(caller_bot) || task.session_id == Some(caller_session) {
        return Err(
            "Forbidden: only the task's reviewer (from its review session) can record a verdict."
                .to_owned(),
        );
    }
    if task.status != KanbanStatus::Review {
        return Err(format!(
            "A verdict can only be recorded while the task is in review (current status: {}).",
            task.status.as_str()
        ));
    }
    Ok(())
}

pub(super) fn parse_mcp_job_action(raw: Option<&Value>) -> Result<JobAction, String> {
    let Some(val) = raw else {
        return Ok(JobAction::default());
    };
    if val.is_null() {
        return Ok(JobAction::default());
    }
    if let Some(s) = val.as_str() {
        return match s.trim().to_ascii_lowercase().as_str() {
            "" | "bot_prompt" => Ok(JobAction::BotPrompt),
            "reminder" => Ok(JobAction::Reminder),
            "digest" => Ok(JobAction::Digest { summarize: false }),
            "memory_review" => Ok(JobAction::MemoryReview),
            "evolve_layer_a" => Ok(JobAction::EvolveLayerA),
            "backup" => Err(MCP_BACKUP_REFUSED.to_owned()),
            other => Err(format!(
                "invalid action `{other}`; expected `bot_prompt`, `reminder`, `digest`, `memory_review`, `evolve_layer_a`, or a tagged JobAction JSON object"
            )),
        };
    }
    let action = serde_json::from_value::<JobAction>(val.clone())
        .map_err(|e| format!("invalid `action` object: {e}"))?;
    // Backup jobs copy every bot's `hespa.db` / `memory.db` to an arbitrary directory
    // and prune `auto-*` folders there, so agents may never schedule them.
    if matches!(action, JobAction::Backup { .. }) {
        return Err(MCP_BACKUP_REFUSED.to_owned());
    }
    Ok(action)
}

/// Parses MCP `deliver_to` (array of strings or one comma-separated string).
pub(super) fn parse_mcp_deliver_to(
    raw: Option<&Value>,
) -> Result<Vec<hespa_proto::DeliveryTarget>, String> {
    match raw {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => hespa_proto::DeliveryTarget::parse_list(s),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| "`deliver_to` entries must be strings".to_owned())?;
                for target in hespa_proto::DeliveryTarget::parse_list(s)? {
                    if !out.contains(&target) {
                        out.push(target);
                    }
                }
            }
            Ok(out)
        }
        Some(_) => Err("`deliver_to` must be an array of strings".to_owned()),
    }
}

pub(super) const MCP_BACKUP_REFUSED: &str =
    "backup jobs can only be created by the operator (CLI, TUI or Web PWA), not via MCP";
