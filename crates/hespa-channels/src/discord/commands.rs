use super::*;

impl DiscordBridgeState {
    pub(super) async fn handle_command(&mut self, channel_id: &str, cmd: DiscordCommand) {
        self.prune_stale_waiters();
        let now = Instant::now();
        let default_bot = self.default_bot_for(channel_id);
        match cmd {
            DiscordCommand::Help => {
                self.reply(
                    channel_id,
                    format!(
                        "**Hespa** · default: `@{}`\n\n\
                         `/bots` · `/threads [bot]` · `/thread <title>` · `/main` · `/stop [bot]`\n\
                         `/model <name|default>` · `/effort <level>` · `/mode <mode>`\n\
                         `/goal <text>` | `status|pause|resume|clear|gate add <cmd>|gate clear`\n\
                         `/loop [interval] <prompt> [--times N|--forever]` | `status|pause|resume|stop`\n\
                         `/btw <question>` · `/bg <prompt>` · `/save [md|json|html]`\n\
                         `/kanban [list|create <title>|dispatch]`\n\
                         `/needs [<action> <id>]` · `/memory <query>` · `/status`\n\
                         `/voice on|off|status` (spoken replies)\n\n\
                         Prefix with `@bot` to target another bot.",
                        default_bot
                    ),
                )
                .await;
            }
            DiscordCommand::Status => {
                let text = self.format_status(channel_id);
                self.reply(channel_id, text).await;
            }
            DiscordCommand::Voice { arg } => {
                let key = voice_reply::chat_key("discord", channel_id);
                let text = voice_reply::handle_voice_command(&self.data_dir(), &key, &arg);
                self.reply(channel_id, text).await;
            }
            DiscordCommand::Bots => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                self.note_request_channel(channel_id);
                self.pending_bots_cmd.push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::ListBots).await;
            }
            DiscordCommand::Threads { bot_name } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let target = bot_name.as_deref().unwrap_or(&default_bot);
                let Some(bot) = self.find_bot_by_name(target).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target)).await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_threads_cmd
                    .entry(bot.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                    .await;
            }
            DiscordCommand::Thread { title } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_title) = parse_bot_routing(&title, &default_bot);
                if clean_title.is_empty() {
                    self.reply(channel_id, "Usage: /thread <title>").await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                let title_owned = clean_title.to_owned();
                self.note_request_channel(channel_id);
                self.pending_thread_creates
                    .entry((bot.id, title_owned.clone()))
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::CreateThread {
                    bot_id: bot.id,
                    title: title_owned,
                    worktree: false,
                    id: None,
                    untrusted: false,
                })
                .await;
            }
            DiscordCommand::Main => {
                if let Some(bot) = self.find_bot_by_name(&default_bot).cloned() {
                    self.select_main_session(channel_id, &bot);
                    self.reply(
                        channel_id,
                        format!("Switched back to main session for @{}.", bot.name),
                    )
                    .await;
                } else {
                    self.reply(channel_id, self.unknown_bot_hint(&default_bot))
                        .await;
                }
            }
            DiscordCommand::Stop { target_bot } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let target_name = target_bot.as_deref().unwrap_or(&default_bot);
                let (bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.send_ws(ClientFrame::Interrupt {
                    session_id: session.id,
                })
                .await;
                self.reply(
                    channel_id,
                    format!("Interrupting active turn on @{}.", bot.name),
                )
                .await;
            }
            DiscordCommand::Model { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(model_opt) = parse_model_arg(value) else {
                    self.reply(channel_id, "Usage: /model <name|default>").await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (channel_id.to_owned(), BotUpdateKind::Model)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        model: Some(model_opt),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            DiscordCommand::Effort { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(effort) = parse_effort_arg(value) else {
                    self.reply(
                        channel_id,
                        "Usage: /effort <default|low|medium|high|xhigh|max>",
                    )
                    .await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (channel_id.to_owned(), BotUpdateKind::Effort)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        effort: Some(effort),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            DiscordCommand::Mode { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, value) = parse_bot_routing(&arg, &default_bot);
                let Some(permissions) = parse_permission_mode_arg(value) else {
                    self.reply(channel_id, "Usage: /mode <bypass|acceptEdits|plan|manual>")
                        .await;
                    return;
                };
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bot_updates
                    .entry(bot.id)
                    .or_default()
                    .push((now, (channel_id.to_owned(), BotUpdateKind::Mode)));
                self.send_ws(ClientFrame::UpdateBot {
                    bot_id: bot.id,
                    spec: UpdateBotSpec {
                        permissions: Some(permissions),
                        ..UpdateBotSpec::default()
                    },
                })
                .await;
            }
            DiscordCommand::Memory { query } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    self.reply(channel_id, "Usage: /memory <query>").await;
                    return;
                }
                let (bot_id, clean_query) = if trimmed.starts_with('@') {
                    let (maybe_bot, rest) = parse_bot_routing(trimmed, &default_bot);
                    if !rest.is_empty()
                        && let Some(bot) = self.find_bot_by_name(maybe_bot)
                    {
                        (Some(bot.id), rest.to_owned())
                    } else {
                        (None, trimmed.to_owned())
                    }
                } else {
                    (None, trimmed.to_owned())
                };
                self.note_request_channel(channel_id);
                self.pending_memory_recalls
                    .entry(clean_query.clone())
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::RecallMemory {
                    query: clean_query,
                    bot_id,
                    as_of: None,
                    limit: MEMORY_RECALL_LIMIT,
                })
                .await;
            }
            DiscordCommand::Goal { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_goal_arg(rest) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(channel_id, usage).await;
                        return;
                    }
                };
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.ensure_subscribed(session.id, session.last_seq).await;
                self.pending_goal_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                match parsed {
                    ParsedGoalCmd::Action(action) => {
                        self.send_ws(ClientFrame::GoalAction {
                            session_id: session.id,
                            action,
                        })
                        .await;
                    }
                    ParsedGoalCmd::Set {
                        objective,
                        contract,
                        max_turns,
                    } => {
                        self.send_ws(ClientFrame::SetGoal {
                            session_id: session.id,
                            objective,
                            contract,
                            subgoals: Vec::new(),
                            quality_gates: Vec::new(),
                            max_turns,
                        })
                        .await;
                    }
                }
            }
            DiscordCommand::Loop { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_loop_arg(rest) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(channel_id, usage).await;
                        return;
                    }
                };
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.ensure_subscribed(session.id, session.last_seq).await;
                self.pending_loop_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                match parsed {
                    ParsedLoopCmd::Action(action) => {
                        self.send_ws(ClientFrame::LoopAction {
                            session_id: session.id,
                            action,
                        })
                        .await;
                    }
                    ParsedLoopCmd::Set {
                        prompt,
                        interval_secs,
                        max_ticks,
                    } => {
                        self.send_ws(ClientFrame::SetLoop {
                            session_id: session.id,
                            prompt,
                            interval_secs,
                            max_ticks,
                        })
                        .await;
                    }
                }
            }
            DiscordCommand::Btw { question } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_q) = parse_bot_routing(&question, &default_bot);
                if clean_q.is_empty() {
                    self.reply(channel_id, "Usage: /btw <question>").await;
                    return;
                }
                let clean_q_owned = clean_q.to_owned();
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.pending_btw_cmds
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::AskBtw {
                    session_id: session.id,
                    question: clean_q_owned,
                })
                .await;
            }
            DiscordCommand::Bg { prompt } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, clean_prompt) = parse_bot_routing(&prompt, &default_bot);
                if clean_prompt.is_empty() {
                    self.reply(channel_id, "Usage: /bg <prompt>").await;
                    return;
                }
                let clean_prompt_owned = clean_prompt.to_owned();
                let Some(bot) = self.find_bot_by_name(target_name).cloned() else {
                    self.reply(channel_id, self.unknown_bot_hint(target_name))
                        .await;
                    return;
                };
                self.note_request_channel(channel_id);
                self.pending_bg_starts
                    .entry(bot.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::RunBackground {
                    bot_id: bot.id,
                    prompt: clean_prompt_owned,
                    title: None,
                })
                .await;
            }
            DiscordCommand::Needs { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                match parse_needs_arg(&arg) {
                    Ok(ParsedNeedsCmd::List) => {
                        self.note_request_channel(channel_id);
                        self.pending_needs_list.push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::ListNeedsYou {
                            include_remote: false,
                        })
                        .await;
                    }
                    Ok(ParsedNeedsCmd::Act { query, action }) => {
                        match self.needs_tokens.resolve(&query) {
                            Ok(item_id) => {
                                self.request_needs_act(channel_id, item_id, action).await;
                            }
                            Err(err) => self.reply(channel_id, err).await,
                        }
                    }
                    Err(_) => self.reply(channel_id, NEEDS_USAGE).await,
                }
            }
            DiscordCommand::Kanban { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let parsed = match parse_kanban_arg(&arg) {
                    Ok(cmd) => cmd,
                    Err(usage) => {
                        self.reply(channel_id, usage).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                match parsed {
                    ParsedKanbanCmd::List { board } => {
                        self.pending_kanban_list.push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::ListKanban { board }).await;
                    }
                    ParsedKanbanCmd::Create {
                        target_bot,
                        title,
                        body,
                    } => {
                        let assignee_bot_id = match target_bot {
                            Some(ref name) => {
                                let Some(bot) = self.find_bot_by_name(name) else {
                                    self.reply(channel_id, self.unknown_bot_hint(name)).await;
                                    return;
                                };
                                Some(bot.id)
                            }
                            None => None,
                        };
                        self.pending_kanban_create
                            .push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::CreateKanbanTask {
                            board: None,
                            title,
                            body,
                            assignee_bot_id,
                            reviewer_bot_id: None,
                            workspace_mode: KanbanWorkspaceMode::BotCwd,
                            parent_ids: Vec::new(),
                            goal_mode: false,
                            quality_gate_cmd: None,
                        })
                        .await;
                    }
                    ParsedKanbanCmd::Dispatch { board } => {
                        self.pending_kanban_list.push((now, channel_id.to_owned()));
                        self.send_ws(ClientFrame::DispatchKanban { board }).await;
                    }
                }
            }
            DiscordCommand::Save { arg } => {
                if !self.connected {
                    self.reply(channel_id, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (target_name, fmt_arg) = parse_bot_routing(&arg, &default_bot);
                let Some(format) = parse_export_format_arg(fmt_arg) else {
                    self.reply(channel_id, SAVE_USAGE).await;
                    return;
                };
                let (_bot, session) = match self.resolve_active_session(channel_id, target_name) {
                    Ok(pair) => pair,
                    Err(hint) => {
                        self.reply(channel_id, hint).await;
                        return;
                    }
                };
                self.note_request_channel(channel_id);
                self.session_origin_channel
                    .insert(session.id, channel_id.to_owned());
                self.pending_exports
                    .entry(session.id)
                    .or_default()
                    .push((now, channel_id.to_owned()));
                self.send_ws(ClientFrame::ExportSession {
                    session_id: session.id,
                    format,
                    redact_secrets: true,
                })
                .await;
            }
        }
    }
}

impl DiscordBridgeState {
    pub(super) fn unknown_bot_hint(&self, name: &str) -> String {
        if self.bots.is_empty() {
            format!("Bot @{name} not found (no bots configured on daemon).")
        } else {
            let names: Vec<&str> = self.bots.iter().map(|b| b.name.as_str()).collect();
            format!(
                "Bot @{name} not found. Available bots: {}",
                names.join(", ")
            )
        }
    }

    pub(super) fn format_bots_list(&self) -> String {
        if self.bots.is_empty() {
            return "No bots configured on the Hespa daemon.".to_owned();
        }
        let mut lines = vec![format!("**Bots ({}):**", self.bots.len())];
        for bot in &self.bots {
            let default_tag = if bot.name.eq_ignore_ascii_case(&self.config.default_bot) {
                " (default)"
            } else {
                ""
            };
            let model_tag = bot
                .model
                .as_deref()
                .map(|m| format!(" · {m}"))
                .unwrap_or_default();
            lines.push(format!(
                "• `@{} [{}{}]`{}",
                bot.name,
                bot.engine.display_name(),
                model_tag,
                default_tag
            ));
        }
        lines.join("\n")
    }

    pub(super) fn format_threads_list(&self, channel_id: &str, bot_id: Uuid) -> String {
        let bot_name = self
            .bot_name_by_id(bot_id)
            .unwrap_or(&self.config.default_bot);
        let active_id = self.chat_thread(channel_id, bot_id);
        let sessions = self
            .sessions_by_bot
            .get(&bot_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let threads: Vec<&Session> = sessions
            .iter()
            .filter(|s| s.kind == SessionKind::Thread)
            .collect();

        if threads.is_empty() {
            return format!(
                "No threads yet for @{bot_name}. Use `/thread <title>` to open a new thread."
            );
        }

        let mut lines = vec![format!("**Threads for @{bot_name} ({}):**", threads.len())];
        for thread in threads {
            let marker = if active_id == Some(thread.id) {
                " [active]"
            } else {
                ""
            };
            lines.push(format!(
                "• {}{} ({})",
                thread.title,
                marker,
                thread.status.as_str()
            ));
        }
        lines.push(
            "Use `/thread <title>` to open one, or `/main` to return to main chat.".to_owned(),
        );
        lines.join("\n")
    }

    pub(super) fn format_status(&self, channel_id: &str) -> String {
        let conn = if self.connected {
            "connected"
        } else {
            "disconnected (reconnecting)"
        };
        let mut lines = vec![format!("Daemon: {conn}")];
        if let Some(info) = &self.daemon_info {
            lines.push(format!(
                "Host: {} (v{})",
                info.host_name, info.daemon_version
            ));
            if let Some(cv) = &info.claude_version {
                lines.push(format!("Claude CLI: {cv}"));
            }
            if !info.engines.is_empty() {
                let summary: Vec<String> = info
                    .engines
                    .iter()
                    .map(|e| {
                        let state = if e.available { "ok" } else { "missing" };
                        format!("{}: {state}", e.engine.display_name())
                    })
                    .collect();
                lines.push(format!("Engines: {}", summary.join(", ")));
            }
            if info.active_goals_count > 0
                || info.active_loops_count > 0
                || info.kanban_open_count > 0
                || info.hooks_count > 0
            {
                lines.push(format!(
                    "v5: {} goals · {} loops · {} kanban open · {} hooks",
                    info.active_goals_count,
                    info.active_loops_count,
                    info.kanban_open_count,
                    info.hooks_count
                ));
            }
        }
        let default_bot = self.default_bot_for(channel_id);
        lines.push(format!(
            "Bots: {} (default: @{default_bot})",
            self.bots.len(),
        ));
        if let Some(bot) = self.find_bot_by_name(&default_bot)
            && let Some(active_sid) = self.chat_thread(channel_id, bot.id)
            && let Some(title) = self
                .sessions_by_bot
                .get(&bot.id)
                .and_then(|list| list.iter().find(|s| s.id == active_sid))
                .map(|s| s.title.as_str())
        {
            lines.push(format!("Active thread: {title}"));
        }
        lines.join("\n")
    }
}
