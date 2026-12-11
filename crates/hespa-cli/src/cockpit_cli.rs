//! "What needs me?" cockpit on the command line: `hespa needs` (the cross-bot Needs-You
//! queue, answerable in place) and `hespa ps` (Mission Control: everything running).

use std::io::{self, IsTerminal};

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use hespa_proto::cockpit::{find_needs_you_item, needs_you_short_ids};
use hespa_proto::{
    ClientFrame, MissionSnapshot, NeedsYouAction, NeedsYouActionKind, NeedsYouItem,
    NeedsYouSnapshot, NeedsYouUrgency, ParkAction, PermissionBehavior, ServerFrame, compact_age,
    compact_duration,
};
use serde_json::json;
use uuid::Uuid;

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};
use crate::commands::{self, SessionAction};
use crate::prompts_cli::{self, PromptReply};

/// Longest title shown in a table row (the rest is cut with an ellipsis).
const TITLE_MAX_CHARS: usize = 56;

/// Item id plus optional peer host, shared by every `hespa needs <action>`.
#[derive(Debug, Clone, Args)]
pub struct NeedsTarget {
    /// Item id or a unique prefix of it, as shown by `hespa needs` (e.g. `perm:1a2b3c4d`).
    pub id: String,

    /// Mesh host that owns the item (inferred when the id is unique across hosts).
    #[arg(long)]
    pub host: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum NeedsAction {
    /// List everything waiting for you (the default).
    List,
    /// Show one item in full (detail, prompt, available actions).
    Show {
        #[command(flatten)]
        target: NeedsTarget,
    },
    /// Allow a permission prompt once.
    Allow {
        #[command(flatten)]
        target: NeedsTarget,
    },
    /// Allow a permission prompt and remember the engine's suggested rule.
    Always {
        #[command(flatten)]
        target: NeedsTarget,
    },
    /// Deny a permission prompt or decline a question.
    Deny {
        #[command(flatten)]
        target: NeedsTarget,
        /// Reason passed back to the engine.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Approve a plan, a `USER.md` proposal or a Kanban card in review.
    Approve {
        #[command(flatten)]
        target: NeedsTarget,
        /// Plans only: auto-accept the edits that follow.
        #[arg(long)]
        auto_accept: bool,
    },
    /// Reject a plan (keep planning), a proposal or a Kanban card in review.
    Reject {
        #[command(flatten)]
        target: NeedsTarget,
        /// Feedback or reason passed back.
        #[arg(long)]
        reason: Option<String>,
    },
    /// Resume a paused goal.
    Resume {
        #[command(flatten)]
        target: NeedsTarget,
    },
    /// Reply to a blocked, failed or in-review Kanban card (unblocks it and resumes its session).
    Reply {
        #[command(flatten)]
        target: NeedsTarget,
        /// Reply text (several words are joined with spaces).
        #[arg(required = true, num_args = 1..)]
        message: Vec<String>,
    },
    /// Acknowledge an item (marks Inbox items read; hides others until they change).
    Ack {
        #[command(flatten)]
        target: NeedsTarget,
    },
    /// Answer a question: answers in question order or as `N=answer` (option numbers
    /// like `2` or `1,3`, labels or free text). Without answers, asks on a terminal.
    Answer {
        #[command(flatten)]
        target: NeedsTarget,
        answers: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum PsAction {
    /// Show the Mission Control overview (the default).
    List,
    /// Interrupt the running turn of a session (UUID, id prefix, title, `bot/title` or bot name).
    Stop { session: String },
    /// Continue a run waiting for a rate-limit reset right now.
    Resume { session: String },
    /// Stop waiting: blocks the Kanban card, pauses the goal, fails the job run.
    Cancel { session: String },
}

/// CLI verb of an action (`hespa needs <verb> <id>`).
pub const fn action_verb(kind: NeedsYouActionKind) -> &'static str {
    match kind {
        NeedsYouActionKind::Allow => "allow",
        NeedsYouActionKind::AllowAlways => "always",
        NeedsYouActionKind::Deny => "deny",
        NeedsYouActionKind::Answer => "answer",
        NeedsYouActionKind::Approve => "approve",
        NeedsYouActionKind::Reject => "reject",
        NeedsYouActionKind::Resume => "resume",
        NeedsYouActionKind::Reply => "reply",
        NeedsYouActionKind::Ack => "ack",
    }
}

const fn urgency_marker(urgency: NeedsYouUrgency) -> &'static str {
    match urgency {
        NeedsYouUrgency::High => "!",
        NeedsYouUrgency::Normal => "•",
        NeedsYouUrgency::Low => "·",
    }
}

/// Timestamps as the daemon reports them; ages are measured against the snapshot's
/// `generated_at`, so output is deterministic for a given snapshot.
type Stamp = chrono::DateTime<chrono::Utc>;

/// Runtime of something started at Unix milliseconds `start_ms`.
fn runtime_since_ms(now: Stamp, start_ms: u64) -> String {
    let start = i64::try_from(start_ms).unwrap_or(i64::MAX);
    compact_duration(now.timestamp_millis().saturating_sub(start) / 1_000)
}

fn truncate(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let mut out: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn short_uuid(id: Uuid) -> String {
    id.simple().to_string().chars().take(8).collect()
}

/// Left-aligned columns separated by two spaces; the last column is not padded.
fn render_table(indent: &str, header: &[&str], rows: &[Vec<String>]) -> Vec<String> {
    let cols = header.len();
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(cols) {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| -> String {
        let mut out = String::from(indent);
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                out.push_str(cell);
            } else {
                let pad = widths[i].saturating_sub(cell.chars().count());
                out.push_str(cell);
                out.push_str(&" ".repeat(pad + 2));
            }
        }
        out.trim_end().to_owned()
    };
    let mut out = vec![line(header.to_vec())];
    out.extend(
        rows.iter()
            .map(|row| line(row.iter().map(String::as_str).collect())),
    );
    out
}

fn actions_label(item: &NeedsYouItem) -> String {
    if item.actions.is_empty() {
        return "-".to_owned();
    }
    item.actions
        .iter()
        .map(|a| action_verb(*a))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Human-readable Needs-You queue (`hespa needs`).
pub fn format_needs_table(snapshot: &NeedsYouSnapshot) -> String {
    let mut lines = Vec::new();
    let total = snapshot.items.len();
    if total == 0 {
        lines.push("Nothing needs you right now.".to_owned());
    } else {
        let urgent = snapshot.urgent_count();
        let noun = if total == 1 { "item" } else { "items" };
        lines.push(if urgent > 0 {
            format!("Needs you: {total} {noun}, {urgent} blocking an agent")
        } else {
            format!("Needs you: {total} {noun}")
        });
        let short = needs_you_short_ids(&snapshot.items);
        let rows: Vec<Vec<String>> = snapshot
            .items
            .iter()
            .zip(short)
            .map(|(item, handle)| {
                vec![
                    urgency_marker(item.urgency).to_owned(),
                    handle,
                    item.kind.label().to_owned(),
                    item.origin_label(),
                    compact_age(snapshot.generated_at, item.created_at),
                    truncate(&item.title, TITLE_MAX_CHARS),
                    actions_label(item),
                ]
            })
            .collect();
        lines.extend(render_table(
            "",
            &["", "ID", "KIND", "FROM", "AGE", "TITLE", "ACTIONS"],
            &rows,
        ));
    }
    for host in snapshot.hosts.iter().filter(|h| !h.connected) {
        let reason = host
            .error
            .as_deref()
            .map(|e| format!(": {}", truncate(e, 80)))
            .unwrap_or_default();
        lines.push(format!("host {} unreachable{reason}", host.name));
    }
    if snapshot.truncated > 0 {
        lines.push(format!(
            "+{} more not shown (per-kind limit reached)",
            snapshot.truncated
        ));
    }
    if total > 0 {
        lines.push(String::new());
        lines.push(
            "Act with `hespa needs <action> <id>` (e.g. `hespa needs allow <id>`); `hespa needs show <id>` for details."
                .to_owned(),
        );
    }
    lines.join("\n")
}

/// Full view of one item (`hespa needs show`).
pub fn format_needs_item(item: &NeedsYouItem, now: Stamp) -> String {
    let mut lines = vec![
        format!(
            "{} {} — {}",
            urgency_marker(item.urgency),
            item.kind.label(),
            item.title
        ),
        format!("id:      {}", item.id),
    ];
    if let Some(host) = &item.host {
        lines.push(format!("host:    {host}"));
    }
    lines.push(format!("from:    {}", item.origin_label()));
    if let Some(session) = item.session_id {
        let title = item
            .session_title
            .as_deref()
            .map(|t| format!(" ({t})"))
            .unwrap_or_default();
        lines.push(format!("session: {session}{title}"));
    }
    lines.push(format!("waiting: {}", compact_age(now, item.created_at)));
    if let Some(url) = &item.url {
        lines.push(format!("link:    {url}"));
    }
    lines.push(format!("actions: {}", actions_label(item)));
    if !item.detail.trim().is_empty() {
        lines.push(String::new());
        lines.push(item.detail.trim().to_owned());
    }
    if let Some(perm) = &item.permission {
        lines.push(String::new());
        lines.push(prompts_cli::render_prompt(
            &perm.tool_name,
            perm.description.as_deref(),
            &perm.input,
            &perm.suggestions,
        ));
    }
    lines.join("\n")
}

/// Human-readable Mission Control overview (`hespa ps`).
pub fn format_mission(snapshot: &MissionSnapshot) -> String {
    if snapshot.is_empty() {
        return "Nothing is running.".to_owned();
    }
    let now = snapshot.generated_at;
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut extra = String::new();
    if !snapshot.waiting.is_empty() {
        extra.push_str(&format!(" · {} waiting", snapshot.waiting.len()));
    }
    if !snapshot.shipping.is_empty() {
        extra.push_str(&format!(" · {} awaiting CI", snapshot.shipping.len()));
    }
    let mut lines = vec![format!(
        "Mission Control: {} · {} · {} · {} · {} · {}{extra}",
        plural(snapshot.turns.len(), "turn", "turns"),
        plural(snapshot.goals.len(), "goal", "goals"),
        plural(snapshot.loops.len(), "loop", "loops"),
        plural(snapshot.jobs.len(), "job run", "job runs"),
        plural(snapshot.kanban.len(), "Kanban card", "Kanban cards"),
        plural(
            snapshot.background.len(),
            "background task",
            "background tasks"
        ),
    )];

    let mut section = |title: &str, header: &[&str], rows: Vec<Vec<String>>| {
        if rows.is_empty() {
            return;
        }
        lines.push(String::new());
        lines.push(title.to_owned());
        lines.extend(render_table("  ", header, &rows));
    };

    section(
        "Turns",
        &[
            "SESSION",
            "BOT",
            "ENGINE",
            "ORIGIN",
            "RUNTIME",
            "TOOLS",
            "LAST TOOL",
            "CONTEXT",
            "QUEUED",
            "TITLE",
        ],
        snapshot
            .turns
            .iter()
            .map(|t| {
                vec![
                    short_uuid(t.session_id),
                    t.bot_name.clone(),
                    t.engine.display_name().to_owned(),
                    t.origin.clone(),
                    t.started_at
                        .map_or_else(|| "-".to_owned(), |s| compact_age(now, s)),
                    t.tool_calls.to_string(),
                    t.last_tool.clone().unwrap_or_else(|| "-".to_owned()),
                    t.context
                        .as_ref()
                        .and_then(|c| c.percent())
                        .map_or_else(|| "-".to_owned(), |p| format!("{p}%")),
                    t.queued.to_string(),
                    truncate(&t.session_title, TITLE_MAX_CHARS),
                ]
            })
            .collect(),
    );

    section(
        "Waiting (rate limit)",
        &["SESSION", "BOT", "ORIGIN", "RESUMES", "REASON", "TITLE"],
        snapshot
            .waiting
            .iter()
            .map(|w| {
                vec![
                    short_uuid(w.session_id),
                    w.bot_name.clone(),
                    w.origin.clone(),
                    w.waiting_label(),
                    truncate(&w.park.reason, 32),
                    truncate(&w.title, TITLE_MAX_CHARS),
                ]
            })
            .collect(),
    );

    section(
        "Goals",
        &["SESSION", "BOT", "STATUS", "TURNS", "OBJECTIVE"],
        snapshot
            .goals
            .iter()
            .map(|g| {
                vec![
                    short_uuid(g.goal.session_id),
                    g.bot_name.clone(),
                    g.goal.status.as_str().to_owned(),
                    format!("{}/{}", g.goal.turns_used, g.goal.max_turns),
                    truncate(&g.goal.objective, TITLE_MAX_CHARS),
                ]
            })
            .collect(),
    );

    section(
        "Loops",
        &[
            "SESSION", "BOT", "STATUS", "EVERY", "TICKS", "NEXT", "PROMPT",
        ],
        snapshot
            .loops
            .iter()
            .map(|l| {
                let lp = &l.session_loop;
                let next_secs = (lp.next_run_at - now).num_seconds();
                vec![
                    short_uuid(lp.session_id),
                    l.bot_name.clone(),
                    lp.status.as_str().to_owned(),
                    lp.interval_secs.map_or_else(
                        || "adaptive".to_owned(),
                        |s| compact_duration(i64::try_from(s).unwrap_or(i64::MAX)),
                    ),
                    format!("{}/{}", lp.ticks_fired, lp.max_ticks),
                    if next_secs > 0 {
                        format!("in {}", compact_duration(next_secs))
                    } else {
                        "due".to_owned()
                    },
                    truncate(&lp.prompt, TITLE_MAX_CHARS),
                ]
            })
            .collect(),
    );

    section(
        "Job runs",
        &["JOB", "BOT", "RUNTIME", "SESSION"],
        snapshot
            .jobs
            .iter()
            .map(|j| {
                vec![
                    if j.job_name.is_empty() {
                        short_uuid(j.job_id)
                    } else {
                        j.job_name.clone()
                    },
                    j.bot_name.clone(),
                    compact_age(now, j.started_at),
                    j.session_id.map_or_else(|| "-".to_owned(), short_uuid),
                ]
            })
            .collect(),
    );

    section(
        "Kanban (running)",
        &["TASK", "BOARD", "BOT", "UPDATED", "TITLE"],
        snapshot
            .kanban
            .iter()
            .map(|k| {
                vec![
                    short_uuid(k.task_id),
                    k.board.clone(),
                    if k.bot_name.is_empty() {
                        "-".to_owned()
                    } else {
                        k.bot_name.clone()
                    },
                    format!("{} ago", compact_age(now, k.updated_at)),
                    truncate(&k.title, TITLE_MAX_CHARS),
                ]
            })
            .collect(),
    );

    section(
        "Awaiting CI",
        &[
            "TASK", "BOT", "PR", "CI ROUND", "CHECKS", "CHECKED", "TITLE",
        ],
        snapshot
            .shipping
            .iter()
            .map(|s| {
                vec![
                    short_uuid(s.task_id),
                    if s.bot_name.is_empty() {
                        "-".to_owned()
                    } else {
                        s.bot_name.clone()
                    },
                    s.pr_url.clone().unwrap_or_else(|| s.pr_label()),
                    s.ci_round().to_string(),
                    truncate(&s.checks_label(), 40),
                    s.ship.checked_at.map_or_else(
                        || "-".to_owned(),
                        |at| format!("{} ago", compact_age(now, at)),
                    ),
                    truncate(&s.title, TITLE_MAX_CHARS),
                ]
            })
            .collect(),
    );

    section(
        "Background tasks",
        &["SESSION", "BOT", "TYPE", "RUNTIME", "DESCRIPTION"],
        snapshot
            .background
            .iter()
            .map(|b| {
                let kind = match b.task.subagent_type.as_deref() {
                    Some(sub) if !sub.trim().is_empty() => format!("{}:{sub}", b.task.task_type),
                    _ => b.task.task_type.clone(),
                };
                vec![
                    short_uuid(b.session_id),
                    b.bot_name.clone(),
                    kind,
                    b.task
                        .start_time_ms
                        .map_or_else(|| "-".to_owned(), |ms| runtime_since_ms(now, ms)),
                    truncate(&b.task.description, TITLE_MAX_CHARS),
                ]
            })
            .collect(),
    );

    if !snapshot.turns.is_empty() || !snapshot.waiting.is_empty() {
        lines.push(String::new());
    }
    if !snapshot.turns.is_empty() {
        lines.push("Stop a turn with `hespa ps stop <session>`.".to_owned());
    }
    if !snapshot.waiting.is_empty() {
        lines.push(
            "Continue a waiting run now with `hespa ps resume <session>`, or stop waiting with \
             `hespa ps cancel <session>`."
                .to_owned(),
        );
    }
    lines.join("\n")
}

async fn fetch_needs(ws: &mut WsStream, include_remote: bool) -> Result<NeedsYouSnapshot> {
    send_frame(ws, &ClientFrame::ListNeedsYou { include_remote }).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::NeedsYou { snapshot } => return Ok(snapshot),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            // The daemon pushes session, Kanban, goal… updates to every connection; while
            // agents work they can arrive before the reply.
            _ => {}
        }
    }
}

async fn fetch_running(ws: &mut WsStream) -> Result<MissionSnapshot> {
    send_frame(ws, &ClientFrame::ListRunning).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::MissionControl { snapshot } => return Ok(snapshot),
            ServerFrame::Error { message, .. } => bail!("{message}"),
            // Unrelated pushes (see `fetch_needs`).
            _ => {}
        }
    }
}

fn reason_of(reason: Option<String>) -> Option<String> {
    reason
        .map(|r| r.trim().to_owned())
        .filter(|r| !r.is_empty())
}

/// The action an act subcommand stands for (`None` for `answer`, which needs the item).
fn simple_action(action: &NeedsAction) -> Option<NeedsYouAction> {
    Some(match action {
        NeedsAction::Allow { .. } => NeedsYouAction::Allow,
        NeedsAction::Always { .. } => NeedsYouAction::AllowAlways,
        NeedsAction::Deny { reason, .. } => NeedsYouAction::Deny {
            reason: reason_of(reason.clone()),
        },
        NeedsAction::Approve { auto_accept, .. } => NeedsYouAction::Approve {
            auto_accept: *auto_accept,
        },
        NeedsAction::Reject { reason, .. } => NeedsYouAction::Reject {
            reason: reason_of(reason.clone()),
        },
        NeedsAction::Resume { .. } => NeedsYouAction::Resume,
        NeedsAction::Reply { message, .. } => NeedsYouAction::Reply {
            message: message.join(" "),
        },
        NeedsAction::Ack { .. } => NeedsYouAction::Ack,
        NeedsAction::List | NeedsAction::Show { .. } | NeedsAction::Answer { .. } => {
            return None;
        }
    })
}

/// Builds the `answer` action from CLI arguments (or interactively on a terminal).
async fn answer_action(item: &NeedsYouItem, answers: &[String]) -> Result<NeedsYouAction> {
    let Some(perm) = &item.permission else {
        bail!("`{}` is not a question", item.id);
    };
    let questions = hespa_proto::prompts::parse_questions(&perm.input);
    if !answers.is_empty() {
        return Ok(NeedsYouAction::Answer {
            answers: prompts_cli::answers_from_args(&questions, answers)?,
        });
    }
    if !io::stdin().is_terminal() {
        println!(
            "{}",
            prompts_cli::render_prompt(
                &perm.tool_name,
                perm.description.as_deref(),
                &perm.input,
                &perm.suggestions,
            )
        );
        bail!(
            "pass the answers: `hespa needs answer {} <answer>...` (in question order or `N=answer`)",
            item.id
        );
    }
    Ok(
        match prompts_cli::ask_interactively(
            &perm.tool_name,
            perm.description.as_deref(),
            &perm.input,
            &perm.suggestions,
        )
        .await
        {
            PromptReply::Answer(answers) => NeedsYouAction::Answer { answers },
            PromptReply::Respond(PermissionBehavior::Reject { reason }) => {
                NeedsYouAction::Deny { reason }
            }
            PromptReply::Respond(_) => bail!("unexpected answer for a question"),
        },
    )
}

/// `hespa needs [--local] [<action> <id> ...]`.
pub async fn run_needs_command(
    url: &str,
    action: NeedsAction,
    local: bool,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let target = match &action {
        NeedsAction::List => {
            let snapshot = fetch_needs(&mut ws, !local).await?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&snapshot)?);
            } else {
                println!("{}", format_needs_table(&snapshot));
            }
            return Ok(());
        }
        NeedsAction::Show { target }
        | NeedsAction::Allow { target }
        | NeedsAction::Always { target }
        | NeedsAction::Deny { target, .. }
        | NeedsAction::Approve { target, .. }
        | NeedsAction::Reject { target, .. }
        | NeedsAction::Resume { target }
        | NeedsAction::Reply { target, .. }
        | NeedsAction::Ack { target }
        | NeedsAction::Answer { target, .. } => target.clone(),
    };

    let include_remote = !local || target.host.is_some();
    let snapshot = fetch_needs(&mut ws, include_remote).await?;
    let item = find_needs_you_item(&snapshot.items, &target.id, target.host.as_deref())
        .map_err(anyhow::Error::msg)?;

    if let NeedsAction::Show { .. } = action {
        if json_output {
            println!("{}", serde_json::to_string_pretty(item)?);
        } else {
            println!("{}", format_needs_item(item, snapshot.generated_at));
        }
        return Ok(());
    }

    let needs_action = match (&action, simple_action(&action)) {
        (_, Some(a)) => a,
        (NeedsAction::Answer { answers, .. }, None) => answer_action(item, answers).await?,
        _ => bail!("unsupported action"),
    };
    let kind = needs_action.kind();
    if !item.supports(kind) {
        bail!(
            "`{}` ({}) does not support {}; available: {}",
            item.id,
            item.kind.label(),
            action_verb(kind),
            actions_label(item)
        );
    }

    send_frame(
        &mut ws,
        &ClientFrame::NeedsYouAct {
            item_id: item.id.clone(),
            host: item.host.clone(),
            action: needs_action,
        },
    )
    .await?;
    loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::NeedsYouActed {
                item_id,
                host,
                detail,
            } => {
                if json_output {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "item_id": item_id,
                            "host": host,
                            "detail": detail,
                        }))?
                    );
                } else {
                    let place = host.map(|h| format!(" on {h}")).unwrap_or_default();
                    let detail = if detail.trim().is_empty() {
                        "Done.".to_owned()
                    } else {
                        detail
                    };
                    println!("{item_id}{place}: {detail}");
                }
                return Ok(());
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            // Answering a prompt resumes the turn: its session updates arrive first.
            _ => {}
        }
    }
}

/// `hespa ps [stop <session>]`.
pub async fn run_ps_command(url: &str, action: PsAction, json_output: bool) -> Result<()> {
    match action {
        PsAction::List => {
            let mut ws = connect_and_hello(url).await?;
            let snapshot = fetch_running(&mut ws).await?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&snapshot)?);
            } else {
                println!("{}", format_mission(&snapshot));
            }
            Ok(())
        }
        // Session references resolve like every other CLI session argument (UUID, id
        // prefix, title, `bot/title` or bot name for its Main session).
        PsAction::Stop { session } => {
            commands::run_session_command(url, SessionAction::Interrupt { session }, json_output)
                .await
        }
        PsAction::Resume { session } => {
            run_park_act(url, &session, ParkAction::ResumeNow, json_output).await
        }
        PsAction::Cancel { session } => {
            run_park_act(url, &session, ParkAction::Cancel, json_output).await
        }
    }
}

/// `hespa ps resume|cancel <session>`.
async fn run_park_act(
    url: &str,
    session: &str,
    action: ParkAction,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let session_id = crate::resolve::resolve_session(&mut ws, session)
        .await?
        .session
        .id;
    send_frame(&mut ws, &ClientFrame::ParkAct { session_id, action }).await?;
    loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::ParkActed { detail, .. } => {
                if json_output {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "session_id": session_id,
                            "action": action.as_str(),
                            "detail": detail,
                        }))?
                    );
                } else {
                    println!("{detail}");
                }
                return Ok(());
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};
    use hespa_proto::goals::{GoalContract, GoalStatus, LoopStatus, SessionGoal, SessionLoop};
    use hespa_proto::{
        BackgroundTaskInfo, ContextUsage, EngineKind, MissionBackgroundTask, MissionGoal,
        MissionJobRun, MissionKanbanTask, MissionLoop, MissionTurn, NeedsYouHostStatus,
        NeedsYouKind, PendingPermission, SessionStatus,
    };

    fn now() -> Stamp {
        Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn item(
        id: &str,
        kind: NeedsYouKind,
        host: Option<&str>,
        bot: &str,
        title: &str,
        age_secs: i64,
        actions: &[NeedsYouActionKind],
    ) -> NeedsYouItem {
        NeedsYouItem {
            id: id.to_owned(),
            kind,
            urgency: kind.urgency(),
            host: host.map(str::to_owned),
            bot_id: None,
            bot_name: bot.to_owned(),
            session_id: None,
            session_title: None,
            title: title.to_owned(),
            detail: String::new(),
            created_at: now() - Duration::seconds(age_secs),
            actions: actions.to_vec(),
            permission: None,
            task_id: None,
            url: None,
        }
    }

    fn sample_needs() -> NeedsYouSnapshot {
        use NeedsYouActionKind as A;
        NeedsYouSnapshot {
            items: vec![
                item(
                    "perm:11111111-1111-4111-8111-111111111111:req-1",
                    NeedsYouKind::Permission,
                    Some("laptop"),
                    "coder",
                    "Bash: cargo test",
                    125,
                    &[A::Allow, A::AllowAlways, A::Deny],
                ),
                item(
                    "kanban:22222222-2222-4222-8222-222222222222",
                    NeedsYouKind::GateFailed,
                    None,
                    "reviewer",
                    "Fix the login flow",
                    3_700,
                    &[A::Reply, A::Ack],
                ),
                item(
                    "inbox:33333333-3333-4333-8333-333333333333",
                    NeedsYouKind::InboxItem,
                    None,
                    "",
                    "Daily digest",
                    2 * 86_400,
                    &[A::Ack],
                ),
            ],
            hosts: vec![
                NeedsYouHostStatus {
                    name: "laptop".to_owned(),
                    connected: true,
                    count: 1,
                    error: None,
                },
                NeedsYouHostStatus {
                    name: "server".to_owned(),
                    connected: false,
                    count: 0,
                    error: Some("connection refused".to_owned()),
                },
            ],
            truncated: 4,
            generated_at: now(),
        }
    }

    #[test]
    fn needs_table_lists_items_hosts_and_truncation() {
        let out = format_needs_table(&sample_needs());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "Needs you: 3 items, 1 blocking an agent");
        assert!(lines[1].contains("ID") && lines[1].contains("ACTIONS"));
        assert!(lines[2].starts_with("!  perm:11111111"), "{}", lines[2]);
        assert!(lines[2].contains("Permission"));
        assert!(lines[2].contains("laptop/coder"));
        assert!(lines[2].contains("2m"));
        assert!(lines[2].ends_with("allow · always · deny"));
        assert!(lines[3].starts_with("•  kanban:22222222"));
        assert!(lines[3].contains("Gate failed") && lines[3].contains("1h01m"));
        assert!(lines[4].starts_with("·  inbox:33333333"));
        assert!(lines[4].contains("hespa") && lines[4].contains("2d"));
        // Columns line up: every row puts the id at the same (character) offset.
        let col = |line: &str, pat: &str| line.find(pat).map(|b| line[..b].chars().count());
        let id_col = col(lines[1], "ID");
        assert_eq!(col(lines[2], "perm:"), id_col);
        assert_eq!(col(lines[3], "kanban:"), id_col);
        assert_eq!(col(lines[4], "inbox:"), id_col);
        assert!(out.contains("host server unreachable: connection refused"));
        assert!(!out.contains("host laptop"));
        assert!(out.contains("+4 more not shown"));
        assert!(out.contains("hespa needs allow <id>"));
    }

    #[test]
    fn empty_needs_table_says_so() {
        let snapshot = NeedsYouSnapshot {
            generated_at: now(),
            ..NeedsYouSnapshot::default()
        };
        assert_eq!(
            format_needs_table(&snapshot),
            "Nothing needs you right now."
        );
    }

    #[test]
    fn needs_json_round_trips_the_snapshot() -> Result<()> {
        let snapshot = sample_needs();
        let text = serde_json::to_string_pretty(&snapshot)?;
        let value: serde_json::Value = serde_json::from_str(&text)?;
        assert_eq!(value["items"][0]["kind"], "permission");
        assert_eq!(value["items"][0]["urgency"], "high");
        assert_eq!(value["items"][0]["host"], "laptop");
        assert_eq!(value["items"][0]["actions"][1], "allow_always");
        assert_eq!(value["hosts"][1]["connected"], false);
        assert_eq!(value["truncated"], 4);
        let back: NeedsYouSnapshot = serde_json::from_str(&text)?;
        assert_eq!(back, snapshot);
        Ok(())
    }

    #[test]
    fn show_renders_the_prompt_of_a_permission_item() {
        let mut it = sample_needs().items.remove(0);
        it.detail = "Runs the test suite".to_owned();
        it.permission = Some(PendingPermission {
            request_id: "req-1".to_owned(),
            session_id: Uuid::nil(),
            tool_use_id: None,
            tool_name: "Bash".to_owned(),
            description: Some("cargo test".to_owned()),
            input: json!({ "command": "cargo test" }),
            suggestions: Vec::new(),
            created_at: now(),
        });
        let out = format_needs_item(&it, now());
        assert!(out.contains("id:      perm:11111111-1111-4111-8111-111111111111:req-1"));
        assert!(out.contains("host:    laptop"));
        assert!(out.contains("Runs the test suite"));
        assert!(out.contains("[permission] `Bash` — cargo test"));
    }

    #[test]
    fn act_subcommands_map_to_wire_actions() {
        let target = NeedsTarget {
            id: "x".to_owned(),
            host: None,
        };
        assert_eq!(
            simple_action(&NeedsAction::Deny {
                target: target.clone(),
                reason: Some("  ".to_owned()),
            }),
            Some(NeedsYouAction::Deny { reason: None })
        );
        assert_eq!(
            simple_action(&NeedsAction::Approve {
                target: target.clone(),
                auto_accept: true,
            }),
            Some(NeedsYouAction::Approve { auto_accept: true })
        );
        assert_eq!(
            simple_action(&NeedsAction::Reply {
                target: target.clone(),
                message: vec!["ship".to_owned(), "it".to_owned()],
            }),
            Some(NeedsYouAction::Reply {
                message: "ship it".to_owned()
            })
        );
        assert_eq!(
            simple_action(&NeedsAction::Always {
                target: target.clone()
            }),
            Some(NeedsYouAction::AllowAlways)
        );
        assert_eq!(
            simple_action(&NeedsAction::Answer {
                target,
                answers: Vec::new()
            }),
            None
        );
    }

    fn sample_mission() -> MissionSnapshot {
        let session = Uuid::parse_str("aaaaaaaa-0000-4000-8000-000000000001").unwrap_or_default();
        let goal = SessionGoal {
            id: Uuid::nil(),
            session_id: session,
            objective: "Make CI green".to_owned(),
            contract: GoalContract::default(),
            subgoals: Vec::new(),
            quality_gates: Vec::new(),
            staged_gates: Vec::new(),
            max_turns: 20,
            turns_used: 3,
            status: GoalStatus::Active,
            last_gate_summary: None,
            created_at: now(),
            updated_at: now(),
        };
        let session_loop = SessionLoop {
            id: Uuid::nil(),
            session_id: session,
            prompt: "Check the deploy".to_owned(),
            interval_secs: Some(300),
            current_delay_secs: 300,
            max_ticks: 10,
            ticks_fired: 2,
            next_run_at: now() + Duration::seconds(120),
            status: LoopStatus::Active,
            last_reply_hash: None,
            created_at: now(),
            updated_at: now(),
        };
        MissionSnapshot {
            turns: vec![MissionTurn {
                session_id: session,
                session_title: "Fix login".to_owned(),
                bot_id: Uuid::nil(),
                bot_name: "coder".to_owned(),
                engine: EngineKind::default(),
                status: SessionStatus::Running,
                started_at: Some(now() - Duration::seconds(185)),
                last_tool: Some("Bash".to_owned()),
                tool_calls: 12,
                context: Some(ContextUsage {
                    used_tokens: 84_000,
                    window_tokens: 200_000,
                }),
                origin: "chat".to_owned(),
                queued: 1,
            }],
            goals: vec![MissionGoal {
                goal,
                bot_name: "coder".to_owned(),
                session_title: "Fix login".to_owned(),
            }],
            loops: vec![MissionLoop {
                session_loop,
                bot_name: "ops".to_owned(),
                session_title: "Deploy".to_owned(),
            }],
            jobs: vec![MissionJobRun {
                run_id: Uuid::nil(),
                job_id: Uuid::nil(),
                job_name: "nightly-backup".to_owned(),
                bot_name: "ops".to_owned(),
                session_id: None,
                started_at: now() - Duration::seconds(600),
            }],
            kanban: vec![MissionKanbanTask {
                task_id: session,
                board: "default".to_owned(),
                title: "Refactor auth".to_owned(),
                bot_name: String::new(),
                session_id: Some(session),
                updated_at: now() - Duration::seconds(60),
            }],
            background: vec![MissionBackgroundTask {
                session_id: session,
                session_title: "Fix login".to_owned(),
                bot_name: "coder".to_owned(),
                task: BackgroundTaskInfo {
                    task_id: "t1".to_owned(),
                    task_type: "local_agent".to_owned(),
                    description: "Explore the auth module".to_owned(),
                    subagent_type: Some("Explore".to_owned()),
                    start_time_ms: u64::try_from(now().timestamp_millis() - 90_000).ok(),
                },
            }],
            waiting: Vec::new(),
            shipping: Vec::new(),
            generated_at: now(),
        }
    }

    #[test]
    fn mission_overview_renders_every_section() {
        let out = format_mission(&sample_mission());
        assert!(out.starts_with(
            "Mission Control: 1 turn · 1 goal · 1 loop · 1 job run · 1 Kanban card · 1 background task"
        ));
        for title in [
            "\nTurns\n",
            "\nGoals\n",
            "\nLoops\n",
            "\nJob runs\n",
            "\nKanban (running)\n",
            "\nBackground tasks\n",
        ] {
            assert!(out.contains(title), "missing section {title:?}:\n{out}");
        }
        let turn = out
            .lines()
            .find(|l| l.contains("Fix login") && l.contains("aaaaaaaa"))
            .unwrap_or_default();
        for cell in ["coder", "chat", "3m", "12", "Bash", "42%", "Fix login"] {
            assert!(turn.contains(cell), "turn row lacks {cell}: {turn}");
        }
        assert!(out.contains("3/20") && out.contains("Make CI green"));
        assert!(out.contains("5m") && out.contains("2/10") && out.contains("in 2m"));
        assert!(out.contains("nightly-backup") && out.contains("10m"));
        assert!(out.contains("Refactor auth") && out.contains("1m ago"));
        assert!(out.contains("local_agent:Explore") && out.contains("1m"));
        assert!(out.contains("hespa ps stop <session>"));
    }

    #[test]
    fn mission_overview_lists_waiting_runs_with_their_actions() {
        let mut snapshot = sample_mission();
        snapshot.turns.clear();
        snapshot.waiting.push(hespa_proto::MissionParked {
            session_id: Uuid::from_u128(0xbbbb_bbbb_0000_0000_0000_0000_0000_0001),
            session_title: "night".to_owned(),
            bot_id: Uuid::nil(),
            bot_name: "coder".to_owned(),
            origin: "kanban".to_owned(),
            title: "Overnight refactor".to_owned(),
            task_id: None,
            park: hespa_proto::SessionPark {
                kind: hespa_proto::ParkKind::RateLimit,
                until: now() + Duration::minutes(47),
                reason: "five_hour usage limit reached".to_owned(),
            },
        });
        let out = format_mission(&snapshot);
        assert!(
            out.lines()
                .next()
                .unwrap_or_default()
                .ends_with(" · 1 waiting"),
            "{out}"
        );
        assert!(out.contains("\nWaiting (rate limit)\n"), "{out}");
        let row = out
            .lines()
            .find(|l| l.contains("bbbbbbbb"))
            .unwrap_or_default();
        for cell in [
            "coder",
            "kanban",
            "waiting until ",
            "five_hour",
            "Overnight refactor",
        ] {
            assert!(row.contains(cell), "waiting row lacks {cell}: {row}");
        }
        assert!(out.contains("hespa ps resume <session>"));
        assert!(out.contains("hespa ps cancel <session>"));
        assert!(!out.contains("hespa ps stop <session>"));
    }

    #[test]
    fn mission_overview_lists_cards_awaiting_ci_with_pr_round_and_checks() {
        let mut snapshot = sample_mission();
        snapshot.shipping.push(hespa_proto::MissionShipping {
            task_id: Uuid::from_u128(0xcccc_cccc_0000_0000_0000_0000_0000_0001),
            board: "default".to_owned(),
            title: "Add OAuth login".to_owned(),
            bot_name: "coder".to_owned(),
            session_id: None,
            pr_url: Some("https://example.com/acme/app/pull/42".to_owned()),
            ship: hespa_proto::KanbanShipState {
                pr_number: Some(42),
                ci: hespa_proto::KanbanCiState::Failing,
                failing_checks: vec!["test".to_owned(), "lint".to_owned()],
                ci_fix_rounds: 1,
                checked_at: Some(now() - Duration::seconds(90)),
                ..Default::default()
            },
            updated_at: now(),
        });
        let out = format_mission(&snapshot);
        assert!(
            out.lines()
                .next()
                .unwrap_or_default()
                .ends_with(" · 1 awaiting CI"),
            "{out}"
        );
        assert!(out.contains("\nAwaiting CI\n"), "{out}");
        let row = out
            .lines()
            .find(|l| l.contains("cccccccc"))
            .unwrap_or_default();
        for cell in [
            "coder",
            "https://example.com/acme/app/pull/42",
            " 2 ",
            "failing: test, lint",
            "1m ago",
            "Add OAuth login",
        ] {
            assert!(row.contains(cell), "awaiting-CI row lacks {cell:?}: {row}");
        }
    }

    #[test]
    fn empty_mission_says_nothing_runs() -> Result<()> {
        let snapshot = MissionSnapshot {
            generated_at: now(),
            ..MissionSnapshot::default()
        };
        assert_eq!(format_mission(&snapshot), "Nothing is running.");
        let value = serde_json::to_value(sample_mission())?;
        assert_eq!(value["turns"][0]["bot_name"], "coder");
        assert_eq!(value["turns"][0]["origin"], "chat");
        assert_eq!(value["jobs"][0]["job_name"], "nightly-backup");
        Ok(())
    }

    /// Found by the feature audit: `hespa needs` / `hespa ps` / `hespa needs allow` failed
    /// with "unexpected reply: SessionUpdated" when the daemon pushed an update of a busy
    /// session before the reply.
    #[tokio::test]
    async fn needs_and_running_skip_pushes_that_arrive_before_the_reply() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        crate::client::set_cli_data_dir(std::env::temp_dir().join("hespa-cli-cockpit-no-token"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let push: ServerFrame = serde_json::from_value(json!({
                "type": "kanban_task_deleted",
                "task_id": "00000000-0000-4000-8000-000000000001",
            }))
            .unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let frame: ClientFrame = serde_json::from_str(text.as_str()).unwrap();
                let replies = match frame {
                    ClientFrame::ListNeedsYou { .. } => vec![
                        push.clone(),
                        ServerFrame::NeedsYou {
                            snapshot: NeedsYouSnapshot::default(),
                        },
                    ],
                    ClientFrame::ListRunning => vec![
                        push.clone(),
                        ServerFrame::MissionControl {
                            snapshot: MissionSnapshot::default(),
                        },
                    ],
                    _ => Vec::new(),
                };
                for reply in replies {
                    let json = serde_json::to_string(&reply).unwrap();
                    ws.send(Message::Text(json.into())).await.unwrap();
                }
            }
        });
        let (raw, _) = tokio_tungstenite::connect_async(url.as_str())
            .await
            .unwrap();
        let mut ws = crate::client::WsStream::from(raw);
        assert!(fetch_needs(&mut ws, false).await.unwrap().items.is_empty());
        assert!(fetch_running(&mut ws).await.unwrap().turns.is_empty());
    }
}
