use super::*;

impl SlackBridgeState {
    pub(super) async fn handle_command(&mut self, target: &SlackTarget, cmd: SlackCommand) {
        self.prune_stale_waiters();
        let now = Instant::now();
        let default_bot = self.default_bot_for(&target.channel_id);
        match cmd {
            SlackCommand::Help => {
                self.reply(
                    target,
                    format!(
                        "*Hespa* · default: `@{}`\n\n\
                         `/bots` · `/threads [bot]` · `/thread <title>` · `/main` · `/stop [bot]`\n\
                         `/model <name|default>` · `/effort <level>` · `/mode <mode>`\n\
                         `/goal <text> | status|pause|resume|clear|gate add <cmd>|gate clear`\n\
                         `/loop [interval] <prompt> [--times N|--forever] | status|pause|resume|stop`\n\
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
            SlackCommand::Status => {
                let text = self.format_status(&target.channel_id);
                self.reply(target, text).await;
            }
            SlackCommand::Voice { arg } => {
                let text = match &self.voice_data_dir {
                    Some(dir) => voice_reply::handle_voice_command(
                        dir,
                        &voice_reply::chat_key("slack", &target.channel_id),
                        &arg,
                    ),
                    None => "Spoken replies are not available in this bridge.".to_owned(),
                };
                self.reply(target, text).await;
            }
            SlackCommand::Bots => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                self.note_request_target(target);
                self.pending_bots_cmd.push((now, target.clone()));
                self.send_ws(ClientFrame::ListBots).await;
            }
            SlackCommand::Threads { bot_name } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let bot_target = bot_name.as_deref().unwrap_or(&default_bot);
                let Some(bot) = self.find_bot_by_name(bot_target).cloned() else {
                    self.reply(target, self.unknown_bot_hint(bot_target)).await;
                    return;
                };
                self.note_request_target(target);
                self.pending_threads_cmd
                    .entry(bot.id)
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::ListSessions { bot_id: bot.id })
                    .await;
            }
            SlackCommand::Thread { title } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, clean_title) = parse_bot_routing(&title, &default_bot);
                let clean_title = clean_title.to_owned();
                if clean_title.is_empty() {
                    self.reply(target, "Usage: `/thread <title>`").await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
                    let hint = self.unknown_bot_hint(bot_name);
                    self.reply(target, hint).await;
                    return;
                };
                self.note_request_target(target);
                self.pending_thread_creates
                    .entry((bot.id, clean_title.clone()))
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::CreateThread {
                    bot_id: bot.id,
                    title: clean_title,
                    worktree: false,
                    id: None,
                    untrusted: false,
                })
                .await;
            }
            SlackCommand::Main => {
                if let Some(bot) = self.find_bot_by_name(&default_bot).cloned() {
                    self.select_main_session(&target.channel_id, &bot);
                }
                self.reply(
                    target,
                    format!("Switched back to @{default_bot} Main session."),
                )
                .await;
            }
            SlackCommand::Stop { target_bot } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let name = target_bot.as_deref().unwrap_or(&default_bot).to_owned();
                match self.resolve_target_session(&target.channel_id, &name) {
                    Ok((bot, session)) => {
                        self.note_request_target(target);
                        self.send_ws(ClientFrame::Interrupt {
                            session_id: session.id,
                        })
                        .await;
                        self.reply(
                            target,
                            format!("Sent interrupt to @{} ({}).", bot.name, session.title),
                        )
                        .await;
                    }
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Model { arg } => {
                self.handle_bot_setting(target, &arg, BotUpdateKind::Model)
                    .await;
            }
            SlackCommand::Effort { arg } => {
                self.handle_bot_setting(target, &arg, BotUpdateKind::Effort)
                    .await;
            }
            SlackCommand::Mode { arg } => {
                self.handle_bot_setting(target, &arg, BotUpdateKind::Mode)
                    .await;
            }
            SlackCommand::Memory { query } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let trimmed = query.trim();
                if trimmed.is_empty() {
                    self.reply(target, "Usage: `/memory <query>`").await;
                    return;
                }
                let bot_id = self.find_bot_by_name(&default_bot).map(|b| b.id);
                self.note_request_target(target);
                self.pending_memory_recalls
                    .entry(trimmed.to_owned())
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::RecallMemory {
                    query: trimmed.to_owned(),
                    bot_id,
                    as_of: None,
                    limit: MEMORY_RECALL_LIMIT,
                })
                .await;
            }
            SlackCommand::Goal { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_goal_arg(rest) {
                    Ok(p) => p,
                    Err(usage) => {
                        self.reply(target, usage).await;
                        return;
                    }
                };
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.session_origin_target
                            .insert(session.id, target.clone());
                        self.pending_goal_cmds
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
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
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Loop { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&arg, &default_bot);
                let parsed = match parse_loop_arg(rest) {
                    Ok(p) => p,
                    Err(usage) => {
                        self.reply(target, usage).await;
                        return;
                    }
                };
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.session_origin_target
                            .insert(session.id, target.clone());
                        self.pending_loop_cmds
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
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
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Btw { question } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&question, &default_bot);
                let rest = rest.to_owned();
                if rest.is_empty() {
                    self.reply(target, "Usage: `/btw <question>`").await;
                    return;
                }
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.pending_btw_cmds
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
                        self.send_ws(ClientFrame::AskBtw {
                            session_id: session.id,
                            question: rest,
                        })
                        .await;
                    }
                    Err(msg) => self.reply(target, msg).await,
                }
            }
            SlackCommand::Bg { prompt } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, rest) = parse_bot_routing(&prompt, &default_bot);
                let rest = rest.to_owned();
                if rest.is_empty() {
                    self.reply(target, "Usage: `/bg [@bot] <prompt>`").await;
                    return;
                }
                let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
                    let hint = self.unknown_bot_hint(bot_name);
                    self.reply(target, hint).await;
                    return;
                };
                self.note_request_target(target);
                self.pending_bg_starts
                    .entry(bot.id)
                    .or_default()
                    .push((now, target.clone()));
                self.send_ws(ClientFrame::RunBackground {
                    bot_id: bot.id,
                    prompt: rest,
                    title: None,
                })
                .await;
            }
            SlackCommand::Needs { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                match parse_needs_arg(&arg) {
                    Ok(ParsedNeedsCmd::List) => {
                        self.note_request_target(target);
                        self.pending_needs_list.push((now, target.clone()));
                        self.send_ws(ClientFrame::ListNeedsYou {
                            include_remote: false,
                        })
                        .await;
                    }
                    Ok(ParsedNeedsCmd::Act { query, action }) => {
                        match self.needs_tokens.resolve(&query) {
                            Ok(item_id) => self.request_needs_act(target, item_id, action).await,
                            Err(err) => self.reply(target, err).await,
                        }
                    }
                    Err(_) => self.reply(target, NEEDS_USAGE).await,
                }
            }
            SlackCommand::Kanban { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let parsed = match parse_kanban_arg(&arg) {
                    Ok(p) => p,
                    Err(usage) => {
                        self.reply(target, usage).await;
                        return;
                    }
                };
                self.note_request_target(target);
                match parsed {
                    ParsedKanbanCmd::List { board } => {
                        self.pending_kanban_list.push((now, target.clone()));
                        self.send_ws(ClientFrame::ListKanban { board }).await;
                    }
                    ParsedKanbanCmd::Create {
                        target_bot,
                        title,
                        body,
                    } => {
                        let assignee_bot_id = match target_bot {
                            Some(ref name) => match self.find_bot_by_name(name) {
                                Some(b) => Some(b.id),
                                None => {
                                    self.reply(target, self.unknown_bot_hint(name)).await;
                                    return;
                                }
                            },
                            None => self.find_bot_by_name(&default_bot).map(|b| b.id),
                        };
                        self.pending_kanban_create.push((now, target.clone()));
                        self.send_ws(ClientFrame::CreateKanbanTask {
                            board: None,
                            title,
                            body,
                            assignee_bot_id,
                            reviewer_bot_id: None,
                            workspace_mode: KanbanWorkspaceMode::default(),
                            parent_ids: Vec::new(),
                            goal_mode: false,
                            quality_gate_cmd: None,
                        })
                        .await;
                    }
                    ParsedKanbanCmd::Dispatch { board } => {
                        self.send_ws(ClientFrame::DispatchKanban { board }).await;
                        self.reply(target, "Dispatched ready Kanban tasks.").await;
                    }
                }
            }
            SlackCommand::Save { arg } => {
                if !self.connected {
                    self.reply(target, "Hespa daemon is currently disconnected.")
                        .await;
                    return;
                }
                let (bot_name, fmt_str) = parse_bot_routing(&arg, &default_bot);
                let Some(format) = parse_export_format_arg(fmt_str) else {
                    self.reply(target, SAVE_USAGE).await;
                    return;
                };
                match self.resolve_target_session(&target.channel_id, bot_name) {
                    Ok((_bot, session)) => {
                        self.note_request_target(target);
                        self.pending_exports
                            .entry(session.id)
                            .or_default()
                            .push((now, target.clone()));
                        self.send_ws(ClientFrame::ExportSession {
                            session_id: session.id,
                            format,
                            redact_secrets: true,
                        })
                        .await;
                    }
                    Err(msg) => self.reply(target, msg).await,
                }
            }
        }
    }

    pub(super) async fn handle_bot_setting(
        &mut self,
        target: &SlackTarget,
        raw_arg: &str,
        kind: BotUpdateKind,
    ) {
        if !self.connected {
            self.reply(target, "Hespa daemon is currently disconnected.")
                .await;
            return;
        }
        let default_bot = self.default_bot_for(&target.channel_id);
        let (bot_name, value) = parse_bot_routing(raw_arg, &default_bot);
        let Some(bot) = self.find_bot_by_name(bot_name).cloned() else {
            self.reply(target, self.unknown_bot_hint(bot_name)).await;
            return;
        };

        let mut spec = UpdateBotSpec::default();
        match kind {
            BotUpdateKind::Model => match parse_model_arg(value) {
                Some(model_opt) => spec.model = Some(model_opt),
                None => {
                    self.reply(target, "Usage: `/model [@bot] <name|default>`")
                        .await;
                    return;
                }
            },
            BotUpdateKind::Effort => match parse_effort_arg(value) {
                Some(eff) => spec.effort = Some(eff),
                None => {
                    self.reply(
                        target,
                        "Usage: `/effort [@bot] <default|low|medium|high|xhigh|max>`",
                    )
                    .await;
                    return;
                }
            },
            BotUpdateKind::Mode => match parse_permission_mode_arg(value) {
                Some(mode) => spec.permissions = Some(mode),
                None => {
                    self.reply(
                        target,
                        "Usage: `/mode [@bot] <bypass|acceptEdits|plan|manual>`",
                    )
                    .await;
                    return;
                }
            },
        }

        self.note_request_target(target);
        self.pending_bot_updates
            .entry(bot.id)
            .or_default()
            .push((Instant::now(), (target.clone(), kind)));
        self.send_ws(ClientFrame::UpdateBot {
            bot_id: bot.id,
            spec,
        })
        .await;
    }

    pub(super) fn format_bots_list(&self) -> String {
        if self.bots.is_empty() {
            return "No bots configured on Hespa daemon.".to_owned();
        }
        let mut lines = vec![format!("*Bots* ({}):", self.bots.len())];
        for b in &self.bots {
            let marker = if b.name.eq_ignore_ascii_case(&self.config.default_bot) {
                " (default)"
            } else {
                ""
            };
            lines.push(format!(
                "• `@{}`{marker} — {} · model: `{}` · mode: `{:?}`",
                b.name,
                b.engine.display_name(),
                b.model.as_deref().unwrap_or("default"),
                b.permissions,
            ));
        }
        lines.join("\n")
    }

    pub(super) fn format_status(&self, channel_id: &str) -> String {
        let mut lines = vec![format!(
            "*Hespa Slack Bridge* · {}",
            if self.connected {
                "connected"
            } else {
                "disconnected"
            }
        )];
        if let Some(ref info) = self.daemon_info {
            let ready: Vec<&str> = info
                .engines
                .iter()
                .filter(|e| e.available)
                .map(|e| e.engine.display_name())
                .collect();
            lines.push(format!(
                "Daemon: v{} on `{}` · engines: {}",
                info.daemon_version,
                info.host_name,
                if ready.is_empty() {
                    "none".to_owned()
                } else {
                    ready.join(", ")
                }
            ));
            lines.push(format!(
                "Goals: {} · Loops: {} · Kanban open: {} · Hooks: {}",
                info.active_goals, info.active_loops, info.kanban_open_count, info.hooks_count
            ));
        }
        lines.push(format!(
            "Default bot: `@{}` · Bots: {}",
            self.default_bot_for(channel_id),
            self.bots.len()
        ));
        lines.join("\n")
    }
}

pub(super) fn format_threads_list(bot_name: &str, sessions: &[Session]) -> String {
    if sessions.is_empty() {
        return format!("No sessions for @{bot_name}.");
    }
    let mut lines = vec![format!("*Sessions for @{bot_name}* ({}):", sessions.len())];
    for s in sessions.iter().take(15) {
        let kind = if s.kind == SessionKind::Main {
            "main"
        } else {
            "thread"
        };
        lines.push(format!("• [{kind}] *{}* (`{}`)", s.title, s.id));
    }
    lines.join("\n")
}
