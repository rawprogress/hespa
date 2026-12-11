use super::*;

#[derive(Debug, Subcommand)]
pub enum SessionAction {
    /// List sessions (Main + sub-threads) for a bot.
    List {
        /// Bot name or UUID.
        bot: String,
    },
    /// Open a new sub-thread session (optionally in an isolated Git worktree).
    Create {
        /// Bot name or UUID.
        bot: String,

        /// Thread title.
        title: String,

        /// Allocate an isolated Git worktree for the thread.
        #[arg(long)]
        worktree: bool,
    },
    /// Fork an existing session into a new thread (the whole conversation, or with
    /// `--at` from one message of it).
    Fork {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        /// Title of the new thread (default "Fork of <title>").
        title: Option<String>,
        /// Fork from this message (its `#seq`, as shown by `hespa history`): the new thread
        /// holds the conversation up to it and its fresh engine conversation receives it as
        /// context with the first message.
        #[arg(long, value_name = "SEQ", value_parser = crate::commands_session::parse_message_seq)]
        at: Option<i64>,
    },
    /// Rename a session/thread.
    Rename {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        title: String,
    },
    /// Pin or unpin a thread at the top of its bot's sidebar.
    Pin {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        #[arg(long)]
        unpin: bool,
    },
    /// Archive or unarchive a non-main thread.
    Archive {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
        #[arg(long)]
        unarchive: bool,
    },
    /// Permanently delete a non-main thread and its transcript.
    Delete {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
    /// Interrupt an active turn running in a session.
    Interrupt {
        #[arg(help = SESSION_REF_HELP)]
        session: String,
    },
}

pub async fn run_session_command(
    url: &str,
    action: SessionAction,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        SessionAction::List { bot } => {
            let bot_obj = find_bot_by_name_or_id(&mut ws, &bot).await?;
            send_frame(&mut ws, &ClientFrame::ListSessions { bot_id: bot_obj.id }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Sessions { sessions, .. } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&sessions)?);
                    } else if sessions.is_empty() {
                        println!("No sessions found for bot `{}`.", bot_obj.name);
                    } else {
                        for s in sessions {
                            let wt = s
                                .worktree_path
                                .as_deref()
                                .map(|p| format!("  wt={p}"))
                                .unwrap_or_default();
                            let mut tags = String::new();
                            if s.pinned {
                                tags.push_str("  [pinned]");
                            }
                            if s.archived {
                                tags.push_str("  [archived]");
                            }
                            if let Some(label) = s.context.and_then(|c| c.label()) {
                                tags.push_str(&format!("  ctx={label}"));
                            }
                            if let Some(park) = &s.parked {
                                tags.push_str(&format!("  [{}]", park.status_line()));
                            }
                            println!(
                                "{}  {:<6}  {:<18}  seq={:<4}  {}{}{}",
                                s.id,
                                s.kind.as_str(),
                                s.status.as_str(),
                                s.last_seq,
                                s.title,
                                tags,
                                wt
                            );
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Create {
            bot,
            title,
            worktree,
        } => {
            let bot_obj = find_bot_by_name_or_id(&mut ws, &bot).await?;
            send_frame(
                &mut ws,
                &ClientFrame::CreateThread {
                    bot_id: bot_obj.id,
                    title,
                    worktree,
                    id: None,
                    untrusted: false,
                },
            )
            .await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::SessionUpdated { .. })
            })
            .await?
            {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else {
                        println!(
                            "Created thread `{}` (id={}, bot={}{}).",
                            session.title,
                            session.id,
                            bot_obj.name,
                            session
                                .worktree_path
                                .as_deref()
                                .map(|p| format!(", worktree={p}"))
                                .unwrap_or_default()
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Fork { session, title, at } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(
                &mut ws,
                &ClientFrame::ForkSession {
                    session_id,
                    title: title.unwrap_or_default(),
                    at_seq: at,
                },
            )
            .await?;
            // Other session updates may arrive first; the fork is the new child thread.
            let forked = loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::SessionUpdated { .. })
                })
                .await?
                {
                    ServerFrame::SessionUpdated { session }
                        if session.parent_id == Some(session_id) =>
                    {
                        break session;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&forked)?);
            } else {
                match at {
                    Some(seq) => println!(
                        "Forked session at message #{seq} into `{}` (id={}).",
                        forked.title, forked.id
                    ),
                    None => println!("Forked session into `{}` (id={}).", forked.title, forked.id),
                }
            }
        }
        SessionAction::Rename { session, title } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(&mut ws, &ClientFrame::RenameSession { session_id, title }).await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::SessionUpdated { .. })
            })
            .await?
            {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else {
                        println!("Renamed session {} to `{}`.", session.id, session.title);
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Pin { session, unpin } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(
                &mut ws,
                &ClientFrame::PinSession {
                    session_id,
                    pinned: !unpin,
                },
            )
            .await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::SessionUpdated { .. })
            })
            .await?
            {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else if session.pinned {
                        println!("Pinned `{}` ({}).", session.title, session.id);
                    } else {
                        println!("Unpinned `{}` ({}).", session.title, session.id);
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Archive { session, unarchive } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(
                &mut ws,
                &ClientFrame::ArchiveSession {
                    session_id,
                    archived: !unarchive,
                },
            )
            .await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::SessionUpdated { .. })
            })
            .await?
            {
                ServerFrame::SessionUpdated { session } => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&session)?);
                    } else if session.archived {
                        println!("Archived `{}` ({}).", session.title, session.id);
                    } else {
                        println!(
                            "Restored `{}` ({}) from archive.",
                            session.title, session.id
                        );
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Delete { session } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(&mut ws, &ClientFrame::DeleteSession { session_id }).await?;
            match crate::client::recv_matching(&mut ws, |f| {
                matches!(f, ServerFrame::SessionDeleted { .. })
            })
            .await?
            {
                ServerFrame::SessionDeleted { session_id, .. } => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::json!({ "deleted": true, "session_id": session_id })
                        );
                    } else {
                        println!("Deleted session {session_id}.");
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        SessionAction::Interrupt { session } => {
            let session_id = resolve_session(&mut ws, &session).await?.session.id;
            send_frame(&mut ws, &ClientFrame::Interrupt { session_id }).await?;
            crate::client::recv_ack(&mut ws).await?;
            println!("Sent interrupt to session {session_id}.");
        }
    }
    Ok(())
}

pub(super) fn attachment_from_path(path: &Path) -> Result<Attachment> {
    let meta = fs::metadata(path)
        .with_context(|| format!("attachment file not found: {}", path.display()))?;
    if meta.is_dir() {
        bail!("attachment path is a directory: {}", path.display());
    }
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("failed to canonicalize attachment path: {}", path.display()))?;
    Ok(Attachment::from_path(
        canonical.to_string_lossy().into_owned(),
        meta.len(),
    ))
}

/// `hespa send --steer` line once the daemon recorded the message.
pub(super) fn steer_outcome_line(steered: bool) -> &'static str {
    if steered {
        "[steered into the running turn]"
    } else {
        "[queued for next turn]"
    }
}

/// What the caller of [`EventPrinter::print`] should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Printed {
    /// The event was printed (or deliberately skipped).
    Continue,
    /// A turn finished; `is_error` mirrors the engine result.
    TurnComplete { is_error: bool },
}

/// Prints a session's event stream for the CLI: assistant text on stdout, tool calls,
/// tasks, goals, loops, deliverables and turn summaries as compact lines on stderr.
/// Shared by `hespa send` and `hespa follow`; user messages and interactive prompts are
/// left to the caller because the two commands treat them differently.
#[derive(Debug, Default)]
pub(crate) struct EventPrinter {
    streamed_any: bool,
}

impl EventPrinter {
    pub(crate) fn print(&mut self, payload: &EventPayload) -> Printed {
        match payload {
            EventPayload::TextDelta { text } => {
                self.streamed_any = true;
                print!("{text}");
                let _ = io::stdout().flush();
            }
            EventPayload::AssistantText { text, .. } => {
                if self.streamed_any {
                    println!();
                } else {
                    println!("{text}");
                }
                self.streamed_any = false;
            }
            EventPayload::ToolCall { tool_name, .. } => {
                eprintln!("[tool] {tool_name}");
            }
            EventPayload::SubagentActivity { .. }
            | EventPayload::TaskStarted { .. }
            | EventPayload::TaskFinished { .. } => {
                if let Some(line) = task_event_line(payload) {
                    eprintln!("{line}");
                }
            }
            EventPayload::PermissionCancelled { reason, .. } => {
                eprintln!("[prompt withdrawn] {reason}");
            }
            EventPayload::GoalStatusChanged {
                status,
                turns_used,
                max_turns,
                detail,
            } => {
                eprintln!(
                    "[goal:{status} {turns_used}/{max_turns}] {detail}",
                    status = status.as_str()
                );
            }
            EventPayload::LoopTick {
                tick,
                max_ticks,
                detail,
            } => {
                eprintln!("[loop {tick}/{max_ticks}] {detail}");
            }
            EventPayload::Deliverables { files } => {
                for f in files {
                    eprintln!(
                        "[deliverable] {} ({}, {} bytes) -> {}",
                        f.filename,
                        f.kind.as_str(),
                        f.size_bytes,
                        f.path
                    );
                }
            }
            EventPayload::TaskListUpdated { items } if !items.is_empty() => {
                for line in task_list_lines(items) {
                    eprintln!("{line}");
                }
            }
            EventPayload::ToolImage {
                file: Some(file),
                width,
                height,
                ..
            } => {
                eprintln!("{}", tool_image_line(file, *width, *height));
            }
            EventPayload::Error { message } => {
                eprintln!("[error] {message}");
            }
            EventPayload::SystemNotice { message } => {
                eprintln!("[notice] {message}");
            }
            EventPayload::ContextCompacted {
                trigger,
                pre_tokens,
                post_tokens,
            } => {
                eprintln!(
                    "[{}]",
                    hespa_proto::context_compacted_label(trigger, *pre_tokens, *post_tokens)
                );
            }
            EventPayload::TurnComplete {
                usage, is_error, ..
            } => {
                if self.streamed_any {
                    println!();
                    self.streamed_any = false;
                }
                eprintln!("{}", turn_summary_line(usage));
                return Printed::TurnComplete {
                    is_error: *is_error,
                };
            }
            _ => {}
        }
        Printed::Continue
    }
}

/// `[done] 1.2s · $0.0100 · 10in/20out · 5 cached · ctx …` line after a turn.
pub(super) fn turn_summary_line(usage: &hespa_proto::TurnUsage) -> String {
    let context = usage
        .context
        .and_then(|c| c.label())
        .map(|label| format!(" · ctx {label}"))
        .unwrap_or_default();
    format!(
        "[done] {:.1}s · ${:.4} · {}in/{}out · {} cached{context}",
        usage.duration_ms as f64 / 1000.0,
        usage.cost_usd,
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens
    )
}

pub async fn run_send(
    url: &str,
    bot_name: &str,
    message: &str,
    images: &[PathBuf],
    explicit_session: Option<&str>,
    auto_approve: bool,
    mode: InboxMode,
) -> Result<()> {
    // Validate & canonicalize all attachments before connecting.
    let mut attachments = Vec::with_capacity(images.len());
    for p in images {
        attachments.push(attachment_from_path(p)?);
    }

    let mut ws = connect_and_hello(url).await?;
    let bot = find_bot_by_name_or_id(&mut ws, bot_name).await?;
    // Without `--session` the bot name itself resolves to its Main session.
    let target = resolve_bot_session(&mut ws, &bot, explicit_session.unwrap_or(&bot.name))
        .await?
        .session;

    send_frame(
        &mut ws,
        &ClientFrame::Subscribe {
            session_id: target.id,
            after_seq: target.last_seq,
            tail: None,
        },
    )
    .await?;
    let _ = recv_frame(&mut ws).await?;

    let delivery_id = Uuid::new_v4();
    send_frame(
        &mut ws,
        &ClientFrame::SendMessage {
            session_id: target.id,
            delivery_id,
            text: message.to_owned(),
            mode,
            attachments,
            untrusted: false,
            origin: None,
        },
    )
    .await?;

    let mut printer = EventPrinter::default();
    loop {
        match recv_frame(&mut ws).await? {
            ServerFrame::Event { event } if event.session_id == target.id => match event.payload {
                EventPayload::UserMessage {
                    delivery_id: recorded,
                    steered,
                    ..
                } if recorded == delivery_id && mode == InboxMode::Steer => {
                    eprintln!("{}", steer_outcome_line(steered));
                }
                EventPayload::PermissionRequest {
                    request_id,
                    tool_name,
                    description,
                    input,
                    suggestions,
                    ..
                } => {
                    let reply = if auto_approve {
                        eprintln!("[permission] auto-answering `{tool_name}`");
                        crate::prompts_cli::auto_reply(&tool_name, &input)
                    } else if io::stdin().is_terminal() {
                        crate::prompts_cli::ask_interactively(
                            &tool_name,
                            description.as_deref(),
                            &input,
                            &suggestions,
                        )
                        .await
                    } else {
                        eprintln!(
                            "{}
[permission] `{tool_name}` needs an answer (non-interactive CLI): run `hespa answer {}` or answer in TUI/Web; `--auto-approve` approves tools and plans",
                            crate::prompts_cli::render_prompt(
                                &tool_name,
                                description.as_deref(),
                                &input,
                                &suggestions
                            ),
                            target.id
                        );
                        continue;
                    };
                    send_frame(&mut ws, &reply.into_frame(target.id, request_id)).await?;
                }
                payload => {
                    if let Printed::TurnComplete { is_error } = printer.print(&payload) {
                        if is_error {
                            bail!("turn ended with error");
                        }
                        break;
                    }
                }
            },
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }

    Ok(())
}

/// `[tasks 1/3]` header plus one `  [x] item` line per checklist entry.
pub(super) fn task_list_lines(items: &[hespa_proto::TaskListItem]) -> Vec<String> {
    let mut lines = vec![format!(
        "[tasks {}]",
        hespa_proto::task_list_progress(items)
    )];
    lines.extend(
        items
            .iter()
            .map(|item| format!("  {} {}", item.marker(), item.label())),
    );
    lines
}

/// `[image] name WxH -> /deliverables/<id> (<path>)` line for a stored tool-result image.
pub(super) fn tool_image_line(
    file: &hespa_proto::DeliverableFile,
    width: Option<u32>,
    height: Option<u32>,
) -> String {
    format!(
        "[image] {} -> /deliverables/{} ({})",
        hespa_proto::tool_image_label(&file.filename, width, height),
        file.id,
        file.path
    )
}

/// Compact stderr line for subagent steps and engine tasks. Subagent work is indented under
/// the `Agent` call and never printed to stdout, which carries only the main answer.
pub(super) fn task_event_line(payload: &EventPayload) -> Option<String> {
    match payload {
        EventPayload::SubagentActivity { event, .. } => match event.as_ref() {
            EventPayload::ToolCall { tool_name, .. } => Some(format!("  [subagent] {tool_name}")),
            EventPayload::ToolResult { is_error: true, .. } => {
                Some("  [subagent] tool error".to_owned())
            }
            EventPayload::ToolImage {
                file: Some(file),
                width,
                height,
                ..
            } => Some(format!(
                "  [subagent] {}",
                tool_image_line(file, *width, *height)
            )),
            _ => None,
        },
        EventPayload::TaskStarted {
            task_type,
            description,
            subagent_type,
            is_backgrounded,
            ..
        } => {
            let kind = match subagent_type {
                Some(sub) => format!("subagent {sub}"),
                None => task_type.clone(),
            };
            let mode = if *is_backgrounded { ", background" } else { "" };
            Some(format!("[task] started ({kind}{mode}): {description}"))
        }
        EventPayload::TaskFinished {
            status, summary, ..
        } => {
            let summary: String = summary.trim().chars().take(200).collect();
            Some(format!("[task] {status}: {summary}"))
        }
        _ => None,
    }
}

pub async fn run_search(
    url: &str,
    web_base: &str,
    query: &str,
    limit: u32,
    json_output: bool,
) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    send_frame(
        &mut ws,
        &ClientFrame::SearchHistory {
            query: query.to_owned(),
            bot_id: None,
            limit,
        },
    )
    .await?;
    let hits = match recv_frame(&mut ws).await? {
        ServerFrame::SearchResults { hits, .. } => hits,
        ServerFrame::Error { message, .. } => bail!("{message}"),
        other => bail!("unexpected reply: {other:?}"),
    };
    // Bot names make readable links; the Web PWA also accepts the bot id.
    let bot_names: std::collections::HashMap<Uuid, String> = if hits.is_empty() {
        std::collections::HashMap::new()
    } else {
        send_frame(&mut ws, &ClientFrame::ListBots).await?;
        loop {
            match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => {
                    break bots.into_iter().map(|b| (b.id, b.name)).collect();
                }
                ServerFrame::Error { .. } => break std::collections::HashMap::new(),
                _ => {}
            }
        }
    };
    let link = |hit: &hespa_proto::SearchHit| {
        let bot = bot_names
            .get(&hit.bot_id)
            .cloned()
            .unwrap_or_else(|| hit.bot_id.to_string());
        session_deep_link(web_base, &bot, hit.session_id, Some(hit.seq))
    };
    if json_output {
        let rows: Vec<serde_json::Value> = hits
            .iter()
            .map(|hit| {
                let mut value = serde_json::to_value(hit).unwrap_or_else(|_| json!({}));
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("url".to_owned(), json!(link(hit)));
                }
                value
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else if hits.is_empty() {
        println!("No matching events.");
    } else {
        for hit in &hits {
            println!(
                "[{} | session {} #{}] {}",
                hit.ts.format("%Y-%m-%d %H:%M"),
                &hit.session_id.to_string()[..8],
                hit.seq,
                hit.snippet
            );
            println!("    {}", link(hit));
        }
    }
    Ok(())
}

/// Base URL of the Web PWA for links: `[remote] public_url` when set, otherwise the
/// daemon's own address derived from its WebSocket URL (`ws://host:port/ws` →
/// `http://host:port`; wildcard binds are already loopback in the local WebSocket URL).
pub fn web_base_url(public_url: Option<&str>, ws_url: &str) -> String {
    if let Some(url) = public_url.map(str::trim).filter(|u| !u.is_empty()) {
        return url.trim_end_matches('/').to_owned();
    }
    let (scheme, rest) = if let Some(rest) = ws_url.strip_prefix("wss://") {
        ("https", rest)
    } else if let Some(rest) = ws_url.strip_prefix("ws://") {
        ("http", rest)
    } else {
        ("http", ws_url)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = match authority.parse::<std::net::SocketAddr>() {
        Ok(addr) if addr.ip().is_unspecified() => {
            let ip: std::net::IpAddr = if addr.is_ipv6() {
                std::net::Ipv6Addr::LOCALHOST.into()
            } else {
                std::net::Ipv4Addr::LOCALHOST.into()
            };
            std::net::SocketAddr::new(ip, addr.port()).to_string()
        }
        _ => authority.to_owned(),
    };
    format!("{scheme}://{authority}")
}

/// Web PWA deep link to a session (`<base>/b/<bot>/s/<session>#seq-<n>`), the same
/// shape the Web PWA router uses. `bot` is a bot name or id.
pub fn session_deep_link(base: &str, bot: &str, session_id: Uuid, seq: Option<i64>) -> String {
    let base = base.trim_end_matches('/');
    let path = format!("{base}/b/{}/s/{session_id}", encode_uri_component(bot));
    match seq {
        Some(seq) => format!("{path}#seq-{seq}"),
        None => path,
    }
}

/// Percent-encodes like JavaScript's `encodeURIComponent`.
pub(super) fn encode_uri_component(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let unreserved = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unreserved {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod deep_link_tests {
    use super::*;

    #[test]
    fn deep_links_encode_bot_names_like_encode_uri_component() {
        let sid = Uuid::nil();
        assert_eq!(
            session_deep_link("http://127.0.0.1:7420", "coder", sid, Some(42)),
            format!("http://127.0.0.1:7420/b/coder/s/{sid}#seq-42")
        );
        assert_eq!(
            session_deep_link("https://box.example/", "my bot/ä", sid, None),
            format!("https://box.example/b/my%20bot%2F%C3%A4/s/{sid}")
        );
        assert_eq!(
            encode_uri_component("a-b_c.d!e~f*g'h(i)"),
            "a-b_c.d!e~f*g'h(i)"
        );
        assert_eq!(encode_uri_component("#?&="), "%23%3F%26%3D");
    }

    #[test]
    fn web_base_prefers_public_url_then_daemon_address() {
        assert_eq!(
            web_base_url(
                Some("https://box.tailnet.ts.net/"),
                "ws://127.0.0.1:7420/ws"
            ),
            "https://box.tailnet.ts.net"
        );
        assert_eq!(
            web_base_url(Some("  "), "ws://127.0.0.1:7420/ws"),
            "http://127.0.0.1:7420"
        );
        assert_eq!(
            web_base_url(None, "wss://host.example:8443/ws"),
            "https://host.example:8443"
        );
        assert_eq!(
            web_base_url(None, "ws://0.0.0.0:7420/ws"),
            "http://127.0.0.1:7420"
        );
        assert_eq!(web_base_url(None, "ws://[::]:7420/ws"), "http://[::1]:7420");
    }
}
