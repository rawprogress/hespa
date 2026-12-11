//! Session-level CLI commands mirroring TUI slash commands: `hespa diff`, `merge`,
//! `discard`, `pr`, `rewind`, `follow`, `history` and `copy`.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Result, bail};
use hespa_proto::{
    Checkpoint, ClientFrame, EventPayload, PendingPermission, ServerFrame, SessionEvent,
    WorktreeActionKind, WorktreeDiffFile,
};
use serde_json::json;
use uuid::Uuid;

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};
use crate::commands::EventPrinter;
use crate::resolve::{ResolvedSession, normalize_prefix, resolve_session, short_id};

/// Default number of history events `hespa follow` prints before tailing.
pub const DEFAULT_FOLLOW_HISTORY: u32 = 20;

/// Default number of events `hespa history` prints per page.
pub const DEFAULT_HISTORY_LIMIT: u32 = 50;

/// Durable events fetched per page while `hespa copy` looks for the last reply.
const COPY_SCAN_WINDOW: u32 = 200;

/// Waits for the reply `pick` accepts, skipping unrelated pushes (session updates,
/// events, broadcasts) and failing on an error frame.
async fn await_reply<T>(
    ws: &mut WsStream,
    mut pick: impl FnMut(ServerFrame) -> Option<T>,
) -> Result<T> {
    loop {
        let frame = recv_frame(ws).await?;
        if let ServerFrame::Error { message, .. } = &frame {
            bail!("{message}");
        }
        if let Some(value) = pick(frame) {
            return Ok(value);
        }
    }
}

/// `bot/title (abcd1234)` label used in prompts and messages.
fn session_label(resolved: &ResolvedSession) -> String {
    format!(
        "{}/{} ({})",
        resolved.bot.name,
        resolved.session.title,
        short_id(resolved.session.id)
    )
}

fn require_worktree(resolved: &ResolvedSession) -> Result<()> {
    if resolved.session.worktree_path.is_none() {
        bail!(
            "session {} has no Git worktree (create one with `hespa session create <bot> <title> --worktree`)",
            session_label(resolved)
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Confirmation
// ---------------------------------------------------------------------------

/// How a destructive command obtains consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmPolicy {
    /// `--yes` was given.
    Proceed,
    /// Ask on the terminal.
    Ask,
    /// No `--yes` and stdin is not a terminal: refuse.
    Refuse,
}

pub fn confirmation_policy(yes: bool, stdin_is_tty: bool) -> ConfirmPolicy {
    if yes {
        ConfirmPolicy::Proceed
    } else if stdin_is_tty {
        ConfirmPolicy::Ask
    } else {
        ConfirmPolicy::Refuse
    }
}

/// `y` / `yes` (any case) confirm; everything else declines.
pub fn is_affirmative(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Applies the confirmation policy. `Ok(false)` means the user declined.
async fn confirm(yes: bool, verb: &str, question: String) -> Result<bool> {
    match confirmation_policy(yes, io::stdin().is_terminal()) {
        ConfirmPolicy::Proceed => Ok(true),
        ConfirmPolicy::Refuse => {
            bail!("refusing to {verb} without confirmation: pass --yes (stdin is not a terminal)")
        }
        ConfirmPolicy::Ask => Ok(crate::prompts_cli::read_line(format!("{question} [y/N] "))
            .await
            .is_some_and(|answer| is_affirmative(&answer))),
    }
}

// ---------------------------------------------------------------------------
// hespa diff
// ---------------------------------------------------------------------------

struct DiffReply {
    branch: String,
    base_branch: String,
    files: Vec<WorktreeDiffFile>,
    pr_url: Option<String>,
}

async fn fetch_diff(ws: &mut WsStream, session_id: Uuid) -> Result<DiffReply> {
    send_frame(ws, &ClientFrame::WorktreeDiffFiles { session_id }).await?;
    await_reply(ws, |frame| match frame {
        ServerFrame::WorktreeDiffFiles {
            session_id: sid,
            branch,
            base_branch,
            files,
            pr_url,
        } if sid == session_id => Some(DiffReply {
            branch,
            base_branch,
            files,
            pr_url,
        }),
        _ => None,
    })
    .await
}

/// `3 files changed, +12 -4` summary of a worktree diff.
pub fn diff_summary(files: &[WorktreeDiffFile]) -> String {
    let additions: u64 = files.iter().map(|f| u64::from(f.additions)).sum();
    let deletions: u64 = files.iter().map(|f| u64::from(f.deletions)).sum();
    let noun = if files.len() == 1 { "file" } else { "files" };
    format!("{} {noun} changed, +{additions} -{deletions}", files.len())
}

/// One aligned `M   path  +3 -1` line per file.
pub fn diff_stat_lines(files: &[WorktreeDiffFile]) -> Vec<String> {
    let width = files
        .iter()
        .map(|f| f.path.chars().count())
        .max()
        .unwrap_or(0);
    files
        .iter()
        .map(|f| {
            format!(
                "{:<3} {:<width$}  +{} -{}",
                f.status, f.path, f.additions, f.deletions
            )
        })
        .collect()
}

pub async fn run_diff(url: &str, session: &str, stat: bool, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    require_worktree(&resolved)?;
    let mut diff = fetch_diff(&mut ws, resolved.session.id).await?;

    if json_output {
        if stat {
            for f in &mut diff.files {
                f.patch.clear();
            }
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "session_id": resolved.session.id,
                "branch": diff.branch,
                "base_branch": diff.base_branch,
                "pr_url": diff.pr_url,
                "summary": diff_summary(&diff.files),
                "files": diff.files,
            }))?
        );
        return Ok(());
    }

    println!(
        "{} → {}: {}",
        diff.branch,
        diff.base_branch,
        diff_summary(&diff.files)
    );
    if let Some(pr) = &diff.pr_url {
        println!("PR: {pr}");
    }
    if diff.files.is_empty() {
        return Ok(());
    }
    for line in diff_stat_lines(&diff.files) {
        println!("  {line}");
    }
    if stat {
        return Ok(());
    }
    for f in &diff.files {
        println!();
        if f.patch.trim().is_empty() {
            println!("--- {} ({}, no textual patch)", f.path, f.status);
        } else {
            print!("{}", f.patch);
            if !f.patch.ends_with('\n') {
                println!();
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// hespa merge / discard
// ---------------------------------------------------------------------------

/// `hespa merge` (`--rebase`) and `hespa discard`: confirms, then runs the worktree action.
pub async fn run_worktree_change(
    url: &str,
    session: &str,
    action: WorktreeActionKind,
    yes: bool,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    require_worktree(&resolved)?;
    let session_id = resolved.session.id;
    let label = session_label(&resolved);

    let (verb, consequence) = match action {
        WorktreeActionKind::Merge => ("merge", "merge it into"),
        WorktreeActionKind::RebaseMerge => ("rebase-merge", "rebase it onto and merge it into"),
        WorktreeActionKind::Discard => (
            "discard",
            "permanently delete the worktree and its branch instead of merging into",
        ),
        WorktreeActionKind::Diff | WorktreeActionKind::CreatePr => {
            bail!("unsupported worktree change: {action:?}")
        }
    };

    let question = if confirmation_policy(yes, io::stdin().is_terminal()) == ConfirmPolicy::Ask {
        let diff = fetch_diff(&mut ws, session_id).await?;
        for line in diff_stat_lines(&diff.files) {
            eprintln!("  {line}");
        }
        format!(
            "{} {label}: {} on {}; {consequence} {}?",
            capitalize(verb),
            diff_summary(&diff.files),
            diff.branch,
            diff.base_branch
        )
    } else {
        String::new()
    };
    if !confirm(yes, verb, question).await? {
        eprintln!("Aborted.");
        return Ok(());
    }

    send_frame(&mut ws, &ClientFrame::WorktreeAction { session_id, action }).await?;
    let output = await_reply(&mut ws, |frame| match frame {
        ServerFrame::WorktreeActionResult {
            session_id: sid,
            output,
            ..
        } if sid == session_id => Some(output),
        _ => None,
    })
    .await?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "session_id": session_id,
                "action": action,
                "output": output,
            }))?
        );
    } else {
        let output = output.trim();
        if !output.is_empty() {
            println!("{output}");
        }
        let done = match action {
            WorktreeActionKind::Discard => "Discarded",
            _ => "Merged",
        };
        eprintln!("{done} worktree of {label}.");
    }
    Ok(())
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

// ---------------------------------------------------------------------------
// hespa pr
// ---------------------------------------------------------------------------

pub async fn run_pr(
    url: &str,
    session: &str,
    title: Option<String>,
    body: Option<String>,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    require_worktree(&resolved)?;
    let session_id = resolved.session.id;
    send_frame(
        &mut ws,
        &ClientFrame::OpenWorktreePr {
            session_id,
            task_id: None,
            title,
            body,
        },
    )
    .await?;
    let (pr_url, output) = await_reply(&mut ws, |frame| match frame {
        ServerFrame::WorktreePrOpened {
            session_id: sid,
            pr_url,
            output,
            ..
        } if sid == session_id => Some((pr_url, output)),
        _ => None,
    })
    .await?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "session_id": session_id,
                "pr_url": pr_url,
                "output": output,
            }))?
        );
    } else {
        let output = output.trim();
        if !output.is_empty() && output != pr_url {
            eprintln!("{output}");
        }
        println!("{pr_url}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// hespa rewind
// ---------------------------------------------------------------------------

/// Picks a checkpoint (newest first, as listed) by 1-based index, full UUID or unique id
/// prefix. Returns the 1-based index and the checkpoint.
/// Parses a message reference: its event seq, with or without a leading `#`.
pub fn parse_message_seq(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim().trim_start_matches('#');
    match trimmed.parse::<i64>() {
        Ok(seq) if seq > 0 => Ok(seq),
        _ => Err(format!("`{raw}` is not a message number (e.g. 42 or #42)")),
    }
}

pub fn select_checkpoint<'a>(
    checkpoints: &'a [Checkpoint],
    selector: &str,
) -> Result<(usize, &'a Checkpoint)> {
    let selector = selector.trim();
    if checkpoints.is_empty() {
        bail!("the session has no checkpoints");
    }
    if let Ok(index) = selector.parse::<usize>()
        && let Some(cp) = index.checked_sub(1).and_then(|i| checkpoints.get(i))
    {
        return Ok((index, cp));
    }
    if let Ok(id) = Uuid::parse_str(selector) {
        return checkpoints
            .iter()
            .enumerate()
            .find(|(_, cp)| cp.id == id)
            .map(|(i, cp)| (i + 1, cp))
            .ok_or_else(|| anyhow::anyhow!("no checkpoint with id {id}"));
    }
    let matches: Vec<(usize, &Checkpoint)> = normalize_prefix(selector)
        .map(|prefix| {
            checkpoints
                .iter()
                .enumerate()
                .filter(|(_, cp)| cp.id.simple().to_string().starts_with(&prefix))
                .map(|(i, cp)| (i + 1, cp))
                .collect()
        })
        .unwrap_or_default();
    match matches.as_slice() {
        [single] => Ok(*single),
        [] => bail!(
            "no checkpoint matches `{selector}` (use an index 1..={} or a unique id prefix; list them with `hespa rewind <session> --list`)",
            checkpoints.len()
        ),
        several => {
            let list: Vec<String> = several
                .iter()
                .map(|(i, cp)| format!("  #{i}  {}  {}", short_id(cp.id), cp.label))
                .collect();
            bail!("checkpoint `{selector}` is ambiguous:\n{}", list.join("\n"))
        }
    }
}

fn checkpoint_line(index: usize, cp: &Checkpoint) -> String {
    let head: String = cp.git_head.chars().take(7).collect();
    let dirty = if cp.stash_ref.is_some() { "+dirty" } else { "" };
    format!(
        "#{index:<3} {}  seq={:<5} {}  {head}{dirty}  {}",
        short_id(cp.id),
        cp.seq,
        cp.created_at.format("%Y-%m-%d %H:%M:%S UTC"),
        cp.label
    )
}

/// What `hespa rewind` restores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewindTarget {
    /// `--to <#|id-prefix>`: a checkpoint from the list.
    Checkpoint(String),
    /// `--message <seq>`: the checkpoint "Rewind to here" picks for that message.
    Message(i64),
}

pub async fn run_rewind(
    url: &str,
    session: &str,
    to: Option<RewindTarget>,
    yes: bool,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    let session_id = resolved.session.id;
    let label = session_label(&resolved);
    send_frame(&mut ws, &ClientFrame::ListCheckpoints { session_id }).await?;
    let checkpoints = await_reply(&mut ws, |frame| match frame {
        ServerFrame::Checkpoints {
            session_id: sid,
            checkpoints,
        } if sid == session_id => Some(checkpoints),
        _ => None,
    })
    .await?;

    let Some(target) = to else {
        if json_output {
            let rows: Vec<_> = checkpoints
                .iter()
                .enumerate()
                .map(|(i, cp)| json!({ "index": i + 1, "checkpoint": cp }))
                .collect();
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else if checkpoints.is_empty() {
            println!("No checkpoints for {label}.");
        } else {
            println!("Checkpoints of {label} (newest first):");
            for (i, cp) in checkpoints.iter().enumerate() {
                println!("  {}", checkpoint_line(i + 1, cp));
            }
            println!("Rewind with `hespa rewind {session} --to <#|id-prefix>`.");
        }
        return Ok(());
    };

    let (index, checkpoint) = match target {
        RewindTarget::Checkpoint(selector) => select_checkpoint(&checkpoints, &selector)?,
        RewindTarget::Message(seq) => {
            let cp = Checkpoint::for_message(&checkpoints, seq).ok_or_else(|| {
                anyhow::anyhow!(
                    "no checkpoint at or after message #{seq} in {label}: no turn started since, so the files are already at that state"
                )
            })?;
            let index = checkpoints
                .iter()
                .position(|c| c.id == cp.id)
                .map_or(1, |i| i + 1);
            (index, cp)
        }
    };
    let checkpoint_id = checkpoint.id;
    send_frame(
        &mut ws,
        &ClientFrame::PreviewRewind {
            session_id,
            checkpoint_id,
        },
    )
    .await?;
    let (workspace, files) = await_reply(&mut ws, |frame| match frame {
        ServerFrame::RewindPreview {
            checkpoint_id: cid,
            workspace,
            files,
            ..
        } if cid == checkpoint_id => Some((workspace, files)),
        _ => None,
    })
    .await?;
    if !json_output {
        print_rewind_preview(&workspace, &files);
    }
    let question = format!(
        "Rewind {label} to checkpoint {}? The files above in {workspace} are restored to that state (the current state is saved first; undo with `hespa rewind {session} --undo`).",
        checkpoint_line(index, checkpoint)
    );
    if !confirm(yes, "rewind", question).await? {
        eprintln!("Aborted.");
        return Ok(());
    }
    send_frame(
        &mut ws,
        &ClientFrame::RewindCheckpoint {
            session_id,
            checkpoint_id,
        },
    )
    .await?;
    let (message, undo_ref) = await_reply(&mut ws, |frame| match frame {
        ServerFrame::RewindResult {
            session_id: sid,
            message,
            undo_ref,
            ..
        } if sid == session_id => Some((message, undo_ref)),
        _ => None,
    })
    .await?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "session_id": session_id,
                "checkpoint_id": checkpoint_id,
                "message": message,
                "undo_ref": undo_ref,
                "files": files,
            }))?
        );
    } else {
        println!("{}", message.trim());
    }
    Ok(())
}

/// Prints what a restore changes: one line per file with its +/- line counts.
fn print_rewind_preview(workspace: &str, files: &[hespa_proto::WorktreeDiffFile]) {
    if files.is_empty() {
        println!("No file changes: {workspace} already matches this checkpoint.");
        return;
    }
    let adds: u32 = files.iter().map(|f| f.additions).sum();
    let dels: u32 = files.iter().map(|f| f.deletions).sum();
    println!(
        "Restoring changes {} file(s) in {workspace} (+{adds} -{dels}); files created later are removed:",
        files.len()
    );
    for f in files {
        println!(
            "  {:<2} {}  +{} -{}",
            f.status, f.path, f.additions, f.deletions
        );
    }
}

/// `hespa rewind <session> --undo [REF]`: brings back the state from before the last
/// restore (`backup_ref`, or the workspace's newest pre-rewind snapshot).
pub async fn run_rewind_undo(
    url: &str,
    session: &str,
    backup_ref: Option<String>,
    yes: bool,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    let session_id = resolved.session.id;
    let label = session_label(&resolved);
    let backup_ref = backup_ref.filter(|r| !r.trim().is_empty());
    let which = backup_ref.as_deref().map_or_else(
        || "the last restore".to_owned(),
        |r| format!("the restore saved as {r}"),
    );
    let question =
        format!("Undo {which} in {label}? Its files come back (the current state is saved first).");
    if !confirm(yes, "undo", question).await? {
        eprintln!("Aborted.");
        return Ok(());
    }
    send_frame(
        &mut ws,
        &ClientFrame::UndoRewind {
            session_id,
            backup_ref,
        },
    )
    .await?;
    let message = await_reply(&mut ws, |frame| match frame {
        ServerFrame::RewindUndone {
            session_id: sid,
            message,
        } if sid == session_id => Some(message),
        _ => None,
    })
    .await?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "session_id": session_id,
                "message": message,
            }))?
        );
    } else {
        println!("{}", message.trim());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// hespa follow
// ---------------------------------------------------------------------------

/// `after_seq` for a subscription that replays the last `history` durable events
/// (`0` = live events only).
pub fn history_start(last_seq: i64, history: u32) -> i64 {
    last_seq.saturating_sub(i64::from(history)).max(0)
}

fn prompt_notice(perm: &PendingPermission, session_id: Uuid) -> String {
    format!(
        "{}\n[prompt] answer with `hespa answer {} --request {}` or in TUI/Web",
        crate::prompts_cli::render_prompt(
            &perm.tool_name,
            perm.description.as_deref(),
            &perm.input,
            &perm.suggestions
        ),
        short_id(session_id),
        perm.request_id
    )
}

/// One `> [image] name (type) -> path` line per attachment of a user message, so images and
/// files in a followed thread stay addressable from the terminal.
pub fn attachment_lines(attachments: &[hespa_proto::Attachment]) -> Vec<String> {
    attachments
        .iter()
        .map(|att| match att {
            hespa_proto::Attachment::Image { path, media_type } => {
                let name = Path::new(path)
                    .file_name()
                    .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
                format!("> [image] {name} ({media_type}) -> {path}")
            }
            hespa_proto::Attachment::File {
                path,
                filename,
                media_type,
                size_bytes,
            } => format!("> [file] {filename} ({media_type}, {size_bytes} bytes) -> {path}"),
        })
        .collect()
}

struct Follower {
    session_id: Uuid,
    json: bool,
    printer: EventPrinter,
}

impl Follower {
    /// Prints one event. Prompts from history are only noted; live ones show how to answer.
    fn event(&mut self, event: &SessionEvent, live: bool) -> Result<()> {
        if self.json {
            println!("{}", serde_json::to_string(event)?);
            return Ok(());
        }
        match &event.payload {
            EventPayload::UserMessage {
                text, attachments, ..
            } => {
                println!();
                for line in text.lines() {
                    println!("> {line}");
                }
                for line in attachment_lines(attachments) {
                    println!("{line}");
                }
                println!();
            }
            EventPayload::PermissionRequest {
                request_id,
                tool_use_id,
                tool_name,
                description,
                input,
                suggestions,
            } if live => {
                let perm = PendingPermission {
                    request_id: request_id.clone(),
                    session_id: self.session_id,
                    tool_use_id: tool_use_id.clone(),
                    tool_name: tool_name.clone(),
                    description: description.clone(),
                    input: input.clone(),
                    suggestions: suggestions.clone(),
                    created_at: event.ts,
                };
                eprintln!("{}", prompt_notice(&perm, self.session_id));
            }
            EventPayload::PermissionRequest { tool_name, .. } => {
                eprintln!("[prompt] {tool_name}");
            }
            payload => {
                self.printer.print(payload);
            }
        }
        Ok(())
    }

    fn pending(&self, perm: &PendingPermission) -> Result<()> {
        if self.json {
            println!(
                "{}",
                serde_json::to_string(&json!({ "pending_permission": perm }))?
            );
        } else {
            eprintln!("{}", prompt_notice(perm, self.session_id));
        }
        Ok(())
    }
}

pub async fn run_follow(url: &str, session: &str, history: u32, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    let session_id = resolved.session.id;
    if !json_output {
        eprintln!("[following {} — Ctrl+C to stop]", session_label(&resolved));
    }
    send_frame(
        &mut ws,
        &ClientFrame::Subscribe {
            session_id,
            after_seq: history_start(resolved.session.last_seq, history),
            tail: None,
        },
    )
    .await?;

    let mut follower = Follower {
        session_id,
        json: json_output,
        printer: EventPrinter::default(),
    };
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        tokio::select! {
            _ = &mut ctrl_c => break,
            frame = recv_frame(&mut ws) => match frame? {
                ServerFrame::Replay {
                    session_id: sid,
                    events,
                    pending_permissions,
                    ..
                } if sid == session_id => {
                    for event in &events {
                        follower.event(event, false)?;
                    }
                    for perm in &pending_permissions {
                        follower.pending(perm)?;
                    }
                }
                ServerFrame::Event { event } if event.session_id == session_id => {
                    follower.event(&event, true)?;
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                _ => {}
            },
        }
    }
    if !json_output {
        eprintln!("\n[stopped following]");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// hespa copy
// ---------------------------------------------------------------------------

/// Text of the last non-empty assistant reply in `events`.
pub fn last_assistant_reply(events: &[SessionEvent]) -> Option<&str> {
    events.iter().rev().find_map(|ev| match &ev.payload {
        EventPayload::AssistantText { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })
}

/// Pages back from the newest event until a page holds an assistant reply (or the history
/// ends); returns that page. Daemons without `load_older_events` get one full replay.
async fn find_last_reply_page(
    ws: &mut WsStream,
    session_id: Uuid,
    last_seq: i64,
) -> Result<Vec<SessionEvent>> {
    let mut before_seq = last_seq.saturating_add(1);
    loop {
        let (events, has_older) =
            match load_older_events(ws, session_id, before_seq, COPY_SCAN_WINDOW).await {
                Ok(page) => page,
                Err(_) if before_seq == last_seq.saturating_add(1) => {
                    return replay_events(ws, session_id, 0).await;
                }
                Err(err) => return Err(err),
            };
        let first_seq = events.first().map(|e| e.seq);
        if last_assistant_reply(&events).is_some() || !has_older {
            return Ok(events);
        }
        match first_seq {
            Some(first) => before_seq = first,
            None => return Ok(events),
        }
    }
}

/// One `load_older_events` page: events before `before_seq` (ascending) and whether even
/// older ones exist.
pub(crate) async fn load_older_events(
    ws: &mut WsStream,
    session_id: Uuid,
    before_seq: i64,
    limit: u32,
) -> Result<(Vec<SessionEvent>, bool)> {
    send_frame(
        ws,
        &ClientFrame::LoadOlderEvents {
            session_id,
            before_seq,
            limit,
            down_to_seq: None,
        },
    )
    .await?;
    await_reply(ws, |frame| match frame {
        ServerFrame::OlderEvents {
            session_id: sid,
            before_seq: before,
            events,
            has_older,
        } if sid == session_id && before == before_seq => Some((events, has_older)),
        _ => None,
    })
    .await
}

/// Which page `hespa history` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryPage {
    /// The newest events before a seq (`None`: the newest events of the session).
    Before(Option<i64>),
    /// The oldest events after a seq.
    After(i64),
    /// Events around a seq.
    Around(i64),
}

async fn load_newer_events(
    ws: &mut WsStream,
    session_id: Uuid,
    after_seq: i64,
    limit: u32,
) -> Result<(Vec<SessionEvent>, bool)> {
    send_frame(
        ws,
        &ClientFrame::LoadNewerEvents {
            session_id,
            after_seq,
            limit,
        },
    )
    .await?;
    await_reply(ws, |frame| match frame {
        ServerFrame::NewerEvents {
            session_id: sid,
            after_seq: after,
            events,
            has_newer,
        } if sid == session_id && after == after_seq => Some((events, has_newer)),
        _ => None,
    })
    .await
}

async fn load_events_around(
    ws: &mut WsStream,
    session_id: Uuid,
    seq: i64,
    radius: u32,
) -> Result<(Vec<SessionEvent>, bool, bool)> {
    send_frame(
        ws,
        &ClientFrame::LoadEventsAround {
            session_id,
            seq,
            radius,
        },
    )
    .await?;
    await_reply(ws, |frame| match frame {
        ServerFrame::EventsAround {
            session_id: sid,
            seq: at,
            events,
            has_older,
            has_newer,
            ..
        } if sid == session_id && at == seq => Some((events, has_older, has_newer)),
        _ => None,
    })
    .await
}

/// `hespa history`: prints one page of a session's history, oldest first, and how to get
/// the pages before and after it.
pub async fn run_history(
    url: &str,
    session: &str,
    limit: u32,
    page: HistoryPage,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    let session_id = resolved.session.id;
    let newest_seq = resolved.session.last_seq;
    let limit = limit.max(1);
    let (events, has_older, has_newer) = match page {
        HistoryPage::Before(before) => {
            let before_seq = before.unwrap_or_else(|| newest_seq.saturating_add(1));
            let (events, has_older) =
                load_older_events(&mut ws, session_id, before_seq, limit).await?;
            let has_newer = before_seq <= newest_seq;
            (events, has_older, has_newer)
        }
        HistoryPage::After(after_seq) => {
            let (events, has_newer) =
                load_newer_events(&mut ws, session_id, after_seq, limit).await?;
            // Seqs start at 1: anything after 0 has older events before it.
            let has_older = events.first().map_or(after_seq, |e| e.seq - 1) > 0;
            (events, has_older, has_newer)
        }
        HistoryPage::Around(seq) => {
            load_events_around(&mut ws, session_id, seq, limit.div_ceil(2)).await?
        }
    };
    let next_before = events.first().map(|e| e.seq).filter(|_| has_older);
    let next_after = events.last().map(|e| e.seq).filter(|_| has_newer);
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "session_id": session_id,
                "events": events,
                "has_older": has_older,
                "has_newer": has_newer,
                "next_before": next_before,
                "next_after": next_after,
            }))?
        );
        return Ok(());
    }
    if events.is_empty() {
        let range = match page {
            HistoryPage::Before(Some(seq)) => format!("before #{seq}"),
            HistoryPage::Before(None) => "yet".to_owned(),
            HistoryPage::After(seq) => format!("after #{seq}"),
            HistoryPage::Around(seq) => format!("around #{seq}"),
        };
        eprintln!("[no events {range} in {}]", session_label(&resolved));
        return Ok(());
    }
    let mut follower = Follower {
        session_id,
        json: false,
        printer: EventPrinter::default(),
    };
    for event in &events {
        follower.event(event, false)?;
    }
    let short = short_id(session_id);
    if next_before.is_some() || next_after.is_some() {
        eprintln!();
    }
    if let Some(next) = next_before {
        eprintln!("[older: hespa history {short} --before {next}]");
    }
    if let Some(next) = next_after {
        eprintln!("[newer: hespa history {short} --after {next}]");
    }
    Ok(())
}

async fn replay_events(
    ws: &mut WsStream,
    session_id: Uuid,
    after_seq: i64,
) -> Result<Vec<SessionEvent>> {
    send_frame(
        ws,
        &ClientFrame::Subscribe {
            session_id,
            after_seq,
            tail: None,
        },
    )
    .await?;
    await_reply(ws, |frame| match frame {
        ServerFrame::Replay {
            session_id: sid,
            events,
            ..
        } if sid == session_id => Some(events),
        _ => None,
    })
    .await
}

/// A clipboard writer command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardTool {
    pub program: &'static str,
    pub args: &'static [&'static str],
}

const PBCOPY: ClipboardTool = ClipboardTool {
    program: "pbcopy",
    args: &[],
};
const WL_COPY: ClipboardTool = ClipboardTool {
    program: "wl-copy",
    args: &[],
};
const XCLIP: ClipboardTool = ClipboardTool {
    program: "xclip",
    args: &["-selection", "clipboard"],
};
const XSEL: ClipboardTool = ClipboardTool {
    program: "xsel",
    args: &["--clipboard", "--input"],
};

/// Clipboard tools to try, most native first.
pub fn clipboard_candidates(macos: bool, wayland: bool) -> Vec<ClipboardTool> {
    if macos {
        vec![PBCOPY, WL_COPY, XCLIP, XSEL]
    } else if wayland {
        vec![WL_COPY, XCLIP, XSEL]
    } else {
        vec![XCLIP, XSEL, WL_COPY]
    }
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

fn pipe_to(program: &Path, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|status| status.success()) && written
}

/// Copies `text` with the first available clipboard tool on `PATH`; returns its name.
fn copy_to_clipboard(text: &str) -> Option<&'static str> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    clipboard_candidates(cfg!(target_os = "macos"), wayland)
        .into_iter()
        .find(|tool| find_in_path(tool.program).is_some_and(|path| pipe_to(&path, tool.args, text)))
        .map(|tool| tool.program)
}

pub async fn run_copy(url: &str, session: &str, print_only: bool, json_output: bool) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    let resolved = resolve_session(&mut ws, session).await?;
    let session_id = resolved.session.id;
    let events = find_last_reply_page(&mut ws, session_id, resolved.session.last_seq).await?;
    let Some(text) = last_assistant_reply(&events) else {
        bail!("no assistant reply in {} yet", session_label(&resolved));
    };

    if print_only {
        print!("{text}");
        if !text.ends_with('\n') {
            println!();
        }
        return Ok(());
    }
    let copied_with = copy_to_clipboard(text);
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "session_id": session_id,
                "copied_with": copied_with,
                "text": text,
            }))?
        );
        return Ok(());
    }
    match copied_with {
        Some(tool) => eprintln!(
            "Copied the last reply of {} ({} chars) with {tool}.",
            session_label(&resolved),
            text.chars().count()
        ),
        None => {
            println!("{text}");
            eprintln!(
                "note: no clipboard tool found on PATH (pbcopy, wl-copy, xclip or xsel); printed the reply instead"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    #[test]
    fn attachment_lines_name_kind_type_and_path() {
        let lines = attachment_lines(&[
            hespa_proto::Attachment::Image {
                path: "/tmp/uploads/sketch.png".to_owned(),
                media_type: "image/png".to_owned(),
            },
            hespa_proto::Attachment::File {
                path: "/tmp/uploads/notes.txt".to_owned(),
                filename: "notes.txt".to_owned(),
                media_type: "text/plain".to_owned(),
                size_bytes: 12,
            },
        ]);
        assert_eq!(
            lines,
            vec![
                "> [image] sketch.png (image/png) -> /tmp/uploads/sketch.png".to_owned(),
                "> [file] notes.txt (text/plain, 12 bytes) -> /tmp/uploads/notes.txt".to_owned(),
            ]
        );
    }

    fn checkpoint(id: &str, label: &str) -> Result<Checkpoint> {
        Ok(Checkpoint {
            id: Uuid::parse_str(id)?,
            session_id: Uuid::nil(),
            seq: 1,
            git_head: "0123456789abcdef".to_owned(),
            stash_ref: None,
            label: label.to_owned(),
            created_at: Utc::now(),
        })
    }

    fn checkpoints() -> Result<Vec<Checkpoint>> {
        Ok(vec![
            checkpoint("aaaa1111-0000-4000-8000-000000000001", "newest")?,
            checkpoint("aaaa2222-0000-4000-8000-000000000002", "middle")?,
            checkpoint("bbbb0000-0000-4000-8000-000000000003", "oldest")?,
        ])
    }

    #[test]
    fn selects_checkpoint_by_index_uuid_and_prefix() -> Result<()> {
        let cps = checkpoints()?;
        assert_eq!(select_checkpoint(&cps, "1")?.1.label, "newest");
        assert_eq!(select_checkpoint(&cps, " 3 ")?.0, 3);
        assert_eq!(
            select_checkpoint(&cps, "aaaa2222-0000-4000-8000-000000000002")?
                .1
                .label,
            "middle"
        );
        assert_eq!(select_checkpoint(&cps, "BBBB")?, (3, &cps[2]));
        assert_eq!(select_checkpoint(&cps, "aaaa1")?.1.label, "newest");
        Ok(())
    }

    #[test]
    fn checkpoint_selection_errors_are_clear() -> Result<()> {
        let cps = checkpoints()?;
        let ambiguous = select_checkpoint(&cps, "aaaa").err().map(|e| e.to_string());
        assert!(
            ambiguous
                .as_deref()
                .is_some_and(|e| e.contains("ambiguous") && e.contains("#1") && e.contains("#2")),
            "{ambiguous:?}"
        );
        let out_of_range = select_checkpoint(&cps, "4").err().map(|e| e.to_string());
        assert!(
            out_of_range.as_deref().is_some_and(|e| e.contains("1..=3")),
            "{out_of_range:?}"
        );
        assert!(select_checkpoint(&cps, "0").is_err());
        assert!(select_checkpoint(&[], "1").is_err());
        assert!(select_checkpoint(&cps, "cccc0000-0000-4000-8000-000000000009").is_err());
        Ok(())
    }

    #[test]
    fn confirmation_policy_requires_yes_without_a_terminal() {
        assert_eq!(confirmation_policy(true, false), ConfirmPolicy::Proceed);
        assert_eq!(confirmation_policy(true, true), ConfirmPolicy::Proceed);
        assert_eq!(confirmation_policy(false, true), ConfirmPolicy::Ask);
        assert_eq!(confirmation_policy(false, false), ConfirmPolicy::Refuse);
        assert!(is_affirmative("y"));
        assert!(is_affirmative(" YES \n"));
        assert!(!is_affirmative(""));
        assert!(!is_affirmative("n"));
        assert!(!is_affirmative("yep"));
    }

    fn diff_file(path: &str, status: &str, additions: u32, deletions: u32) -> WorktreeDiffFile {
        WorktreeDiffFile {
            path: path.to_owned(),
            status: status.to_owned(),
            additions,
            deletions,
            patch: String::new(),
        }
    }

    #[test]
    fn diff_stat_formatting_aligns_and_sums() {
        let files = vec![
            diff_file("src/lib.rs", "M", 10, 2),
            diff_file("README.md", "A", 3, 0),
            diff_file("new.txt", "??", 1, 0),
        ];
        assert_eq!(diff_summary(&files), "3 files changed, +14 -2");
        assert_eq!(
            diff_stat_lines(&files),
            vec![
                "M   src/lib.rs  +10 -2",
                "A   README.md   +3 -0",
                "??  new.txt     +1 -0",
            ]
        );
        assert_eq!(diff_summary(&files[..1]), "1 file changed, +10 -2");
        assert_eq!(diff_summary(&[]), "0 files changed, +0 -0");
        assert!(diff_stat_lines(&[]).is_empty());
    }

    fn event(seq: i64, payload: EventPayload) -> SessionEvent {
        SessionEvent {
            seq,
            session_id: Uuid::nil(),
            ts: Utc::now(),
            payload,
        }
    }

    #[test]
    fn last_reply_is_the_latest_non_empty_assistant_text() {
        let events = vec![
            event(
                1,
                EventPayload::AssistantText {
                    text: "first".to_owned(),
                    thinking_duration_ms: None,
                },
            ),
            event(
                2,
                EventPayload::AssistantText {
                    text: "second".to_owned(),
                    thinking_duration_ms: None,
                },
            ),
            event(
                3,
                EventPayload::AssistantText {
                    text: "  ".to_owned(),
                    thinking_duration_ms: None,
                },
            ),
            event(
                4,
                EventPayload::UserMessage {
                    delivery_id: Uuid::nil(),
                    text: "thanks".to_owned(),
                    attachments: Vec::new(),
                    steered: false,
                    origin: None,
                },
            ),
        ];
        assert_eq!(last_assistant_reply(&events), Some("second"));
        assert_eq!(last_assistant_reply(&events[3..]), None);
        assert_eq!(last_assistant_reply(&[]), None);
    }

    #[test]
    fn follow_history_start_never_goes_negative() {
        assert_eq!(history_start(100, 20), 80);
        assert_eq!(history_start(5, 20), 0);
        assert_eq!(history_start(42, 0), 42);
        assert_eq!(history_start(0, DEFAULT_FOLLOW_HISTORY), 0);
    }

    #[test]
    fn clipboard_candidates_prefer_the_native_tool() {
        let names = |tools: Vec<ClipboardTool>| -> Vec<&str> {
            tools.into_iter().map(|t| t.program).collect()
        };
        assert_eq!(
            names(clipboard_candidates(true, false)),
            ["pbcopy", "wl-copy", "xclip", "xsel"]
        );
        assert_eq!(
            names(clipboard_candidates(false, true)),
            ["wl-copy", "xclip", "xsel"]
        );
        assert_eq!(
            names(clipboard_candidates(false, false)),
            ["xclip", "xsel", "wl-copy"]
        );
    }

    #[test]
    fn capitalize_first_letter() {
        assert_eq!(capitalize("merge"), "Merge");
        assert_eq!(capitalize(""), "");
    }
}
