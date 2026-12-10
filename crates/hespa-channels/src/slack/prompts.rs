use super::*;

impl SlackBridgeState {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn forward_permission_request(
        &mut self,
        target: &SlackTarget,
        session_id: Uuid,
        request_id: &str,
        tool_name: &str,
        description: Option<&str>,
        input: &Value,
        suggestions: &[Value],
    ) {
        if self.seen_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.seen_permissions.clear();
        }
        if !self.seen_permissions.insert(request_id.to_owned()) {
            return;
        }
        let (fallback_text, blocks) = match PromptKind::of(tool_name, input) {
            PromptKind::Question => {
                let questions = parse_questions(input);
                let base = compose_message(
                    &render_question_text(&questions, TextStyle::Slack),
                    None,
                    SLACK_PROMPT_BASE_MAX_CHARS,
                );
                let answers = vec![None; questions.len()];
                let token = self.prompts.track(
                    session_id,
                    request_id,
                    target.clone(),
                    base.clone(),
                    PromptBody::Question {
                        questions: questions.clone(),
                        answers: answers.clone(),
                    },
                );
                let groups =
                    question_buttons(&token, &questions, &answers, SLACK_BUTTON_LABEL_MAX_CHARS);
                let blocks = build_prompt_blocks(&base, &token, &groups);
                (base, blocks)
            }
            PromptKind::Plan => {
                let base =
                    render_plan_text(plan_markdown(input), TextStyle::Slack, SLACK_PLAN_MAX_CHARS);
                let token = self.prompts.track(
                    session_id,
                    request_id,
                    target.clone(),
                    base.clone(),
                    PromptBody::Plan {
                        awaiting_feedback: false,
                    },
                );
                let blocks = build_prompt_blocks(&base, &token, &[plan_buttons(&token)]);
                (base, blocks)
            }
            PromptKind::Permission => {
                let mut prompt = format_permission_prompt(tool_name, description, input, true);
                let always = describe_suggestions(suggestions).map(|desc| {
                    let (label, line) =
                        always_allow_label(&desc, SLACK_BUTTON_LABEL_MAX_CHARS, TextStyle::Slack);
                    if let Some(line) = line {
                        prompt.push_str("\n\n");
                        prompt.push_str(&line);
                    }
                    label
                });
                let blocks =
                    build_permission_blocks(&prompt, session_id, request_id, always.as_deref());
                (prompt, blocks)
            }
        };
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::PermissionPrompt {
                channel_id: target.channel_id.clone(),
                thread_ts: target.thread_ts.clone(),
                request_id: request_id.to_owned(),
                fallback_text,
                blocks,
            })
            .await;
    }

    /// Clears a prompt resolved elsewhere (or withdrawn): updates its message with `note` and
    /// removes the buttons. A prompt still queued or in flight is dropped from the retry
    /// queue and cleared as soon as it lands.
    pub(super) async fn close_prompt_message(&mut self, request_id: String, note: String) {
        if let Some((channel_id, ts, prompt_text)) = self.perm_messages.remove(&request_id) {
            let (text, blocks) = build_closed_prompt_blocks(&prompt_text, &note);
            let _ = self
                .slack_out_tx
                .send(SlackOutbound::UpdateMessage {
                    channel_id,
                    ts,
                    text,
                    blocks,
                })
                .await;
            return;
        }
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions.insert(request_id.clone(), note);
        let _ = self
            .slack_out_tx
            .send(SlackOutbound::DropPermissionPrompt { request_id })
            .await;
    }

    pub(super) async fn on_permission_decision(
        &mut self,
        request_id: String,
        behavior: &PermissionBehavior,
    ) {
        let note = match self.prompts.remove(&request_id) {
            Some(prompt) => remote_decision_note(&prompt, behavior, TextStyle::Slack),
            None => format!("*Decision:* {}", permission_decision_label(behavior)),
        };
        if self.resolved_permissions.contains_key(&request_id)
            && !self.perm_messages.contains_key(&request_id)
        {
            // Answered from this chat while the prompt was in flight: keep that note.
            return;
        }
        self.close_prompt_message(request_id, note).await;
    }

    pub(super) async fn on_permission_cancelled(&mut self, request_id: String, reason: &str) {
        self.prompts.remove(&request_id);
        self.close_prompt_message(request_id, withdrawn_note(reason))
            .await;
    }

    /// Button press on a question or plan prompt.
    pub(super) async fn handle_prompt_action(
        &mut self,
        action: SlackBlockAction,
        token: &str,
        prompt_action: PromptAction,
    ) {
        let Some(request_id) = self.prompts.request_for_token(token) else {
            if let Some(ts) = action.message_ts {
                let base = action.message_text.unwrap_or_else(|| "Prompt".to_owned());
                let (text, blocks) = build_closed_prompt_blocks(
                    &base,
                    "This prompt expired or was already answered.",
                );
                let _ = self
                    .slack_out_tx
                    .send(SlackOutbound::UpdateMessage {
                        channel_id: action.channel_id,
                        ts,
                        text,
                        blocks,
                    })
                    .await;
            }
            return;
        };
        if let Some(ts) = action.message_ts.as_ref()
            && !self.perm_messages.contains_key(&request_id)
            && let Some(prompt) = self.prompts.get(&request_id)
        {
            self.perm_messages.insert(
                request_id.clone(),
                (
                    action.channel_id.clone(),
                    ts.clone(),
                    prompt.base_text.clone(),
                ),
            );
        }
        let Some((update, target)) = self.prompts.get_mut(&request_id).map(|p| {
            let update = p.apply_action(prompt_action);
            (update, p.chat.clone())
        }) else {
            return;
        };
        self.apply_prompt_update(&request_id, &target, update, false)
            .await;
    }

    /// Sends the daemon frame for a completed prompt and refreshes its message. `from_text`
    /// adds a short confirmation reply in `reply_target`.
    pub(super) async fn apply_prompt_update(
        &mut self,
        request_id: &str,
        reply_target: &SlackTarget,
        update: PromptUpdate,
        from_text: bool,
    ) {
        let frame = match &update {
            PromptUpdate::Answered(answers) => {
                self.prompts
                    .get(request_id)
                    .map(|prompt| ClientFrame::AnswerQuestion {
                        session_id: prompt.session_id,
                        request_id: request_id.to_owned(),
                        answers: answers.clone(),
                    })
            }
            PromptUpdate::PlanDecision(behavior) => {
                self.prompts
                    .get(request_id)
                    .map(|prompt| ClientFrame::RespondPermission {
                        session_id: prompt.session_id,
                        request_id: request_id.to_owned(),
                        behavior: behavior.clone(),
                    })
            }
            PromptUpdate::Progress | PromptUpdate::AwaitingFeedback => None,
            PromptUpdate::Invalid(hint) => {
                // Block actions have no reply surface besides the chat itself.
                self.reply(reply_target, hint.clone()).await;
                return;
            }
        };

        if let Some(frame) = frame {
            let Some(prompt) = self.prompts.remove(request_id) else {
                return;
            };
            let note = prompt.outcome_note(&update, TextStyle::Slack);
            self.note_request_target(reply_target);
            self.send_ws(frame).await;
            self.close_prompt_message(request_id.to_owned(), note).await;
            self.mark_resolved_locally(request_id);
            if from_text {
                let text = match update {
                    PromptUpdate::PlanDecision(PermissionBehavior::Reject { .. }) => {
                        "Feedback sent; the agent keeps planning."
                    }
                    PromptUpdate::PlanDecision(_) => "Plan decision sent.",
                    _ => "Answer sent.",
                };
                self.reply(reply_target, text).await;
            }
            return;
        }

        let Some(prompt) = self.prompts.get(request_id) else {
            return;
        };
        let (text, blocks) = open_prompt_blocks(prompt);
        let waiting = match &prompt.body {
            PromptBody::Question { questions, answers } => {
                let open: Vec<String> = answers
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.is_none())
                    .map(|(i, _)| (i + 1).to_string())
                    .collect();
                Some(format!(
                    "Saved. Still waiting for question {} of {}.",
                    open.join(", "),
                    questions.len()
                ))
            }
            PromptBody::Plan { .. } => None,
        };
        if let Some((channel_id, ts, _)) = self.perm_messages.get(request_id) {
            let _ = self
                .slack_out_tx
                .send(SlackOutbound::UpdateMessage {
                    channel_id: channel_id.clone(),
                    ts: ts.clone(),
                    text,
                    blocks,
                })
                .await;
        }
        if from_text && let Some(waiting) = waiting {
            self.reply(reply_target, waiting).await;
        }
    }

    /// A prompt answered from this chat: a late `PermissionDecision` must not overwrite the
    /// answer note.
    pub(super) fn mark_resolved_locally(&mut self, request_id: &str) {
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions
            .entry(request_id.to_owned())
            .or_insert_with(|| "*Answered.*".to_owned());
    }

    /// Takes a plain text message as the answer of a pending question / plan feedback in
    /// this conversation. Returns `false` (message is chat as usual) when nothing is pending.
    pub(super) async fn try_answer_prompt(
        &mut self,
        msg: &SlackInboundMessage,
        text: &str,
    ) -> bool {
        if self.prompts.len() == 0 || !is_answer_candidate(text) {
            return false;
        }
        let target = SlackTarget::new(msg.channel_id.clone(), msg.reply_thread_ts());
        // A threaded reply on the prompt message itself answers that prompt.
        let replied = msg.thread_ts.as_deref().and_then(|thread| {
            self.perm_messages
                .iter()
                .find(|(_, (c, ts, _))| *c == msg.channel_id && ts == thread)
                .map(|(id, _)| id.clone())
        });
        let chat = replied
            .as_deref()
            .and_then(|id| self.prompts.get(id))
            .map_or_else(|| target.clone(), |p| p.chat.clone());
        let Some(request_id) = self.prompts.text_target(&chat, replied.as_deref()) else {
            return false;
        };
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_text(text))
        else {
            return false;
        };
        self.apply_prompt_update(&request_id, &target, update, true)
            .await;
        true
    }

    pub(super) async fn handle_block_action(&mut self, action: SlackBlockAction) {
        if !self.check_authorized(&action.channel_id) {
            return;
        }
        let sender = Some(&action.user_id).filter(|u| !u.trim().is_empty());
        if !is_sender_authorized(
            &self.config.allowed_user_ids,
            action.channel_id.starts_with('D'),
            sender,
        ) {
            warn!(channel_id = %action.channel_id, "rejected Slack action from a user not in allowed_user_ids");
            return;
        }
        if let Some((token, needs_action)) = decode_needs_button(&action.value) {
            let target = SlackTarget::channel_only(action.channel_id.clone());
            match self.needs_tokens.item_id(token).map(str::to_owned) {
                Some(item_id) => {
                    self.request_needs_act(&target, item_id, needs_action).await;
                }
                None => {
                    self.reply(&target, "This list is outdated; send `/needs` again.")
                        .await;
                }
            }
            return;
        }
        if let Some((token, prompt_action)) = decode_prompt_action(&action.value) {
            let token = token.to_owned();
            self.handle_prompt_action(action, &token, prompt_action)
                .await;
            return;
        }
        let Some(parsed) = decode_perm_value(&action.value) else {
            debug!(
                action_id = %action.action_id,
                "ignoring non-permission Slack block_action"
            );
            return;
        };

        let cached = self.perm_messages.remove(&parsed.request_id);
        self.send_ws(ClientFrame::RespondPermission {
            session_id: parsed.session_id,
            request_id: parsed.request_id,
            behavior: parsed.action.to_behavior(),
        })
        .await;

        let ts = action
            .message_ts
            .or_else(|| cached.as_ref().map(|(_, ts, _)| ts.clone()));
        let base_text = cached
            .map(|(_, _, p)| p)
            .or(action.message_text)
            .unwrap_or_else(|| "Permission request".to_owned());

        if let Some(ts) = ts {
            let label = parsed.action.label();
            let blocks = build_resolved_permission_blocks(&base_text, label);
            let _ = self
                .slack_out_tx
                .send(SlackOutbound::UpdateMessage {
                    channel_id: action.channel_id,
                    ts,
                    text: format!("{base_text}\nDecision: {label}"),
                    blocks,
                })
                .await;
        }
    }
}
