use super::*;

impl DiscordBridgeState {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn forward_permission_request(
        &mut self,
        channel_id: &str,
        session_id: Uuid,
        request_id: String,
        tool_name: &str,
        description: Option<&str>,
        input: &Value,
        suggestions: &[Value],
    ) {
        if self.seen_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.seen_permissions.clear();
        }
        if !self.seen_permissions.insert(request_id.clone()) {
            return;
        }

        let (text, components) = match PromptKind::of(tool_name, input) {
            PromptKind::Question => {
                let questions = parse_questions(input);
                let base = compose_message(
                    &render_question_text(&questions, TextStyle::Discord),
                    None,
                    DISCORD_PROMPT_BASE_MAX_CHARS,
                );
                let answers = vec![None; questions.len()];
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    channel_id.to_owned(),
                    base.clone(),
                    PromptBody::Question {
                        questions: questions.clone(),
                        answers: answers.clone(),
                    },
                );
                let components = discord_components(question_buttons(
                    &token,
                    &questions,
                    &answers,
                    DISCORD_BUTTON_LABEL_MAX_CHARS,
                ));
                (base, components)
            }
            PromptKind::Plan => {
                let base = render_plan_text(
                    plan_markdown(input),
                    TextStyle::Discord,
                    DISCORD_PLAN_MAX_CHARS,
                );
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    channel_id.to_owned(),
                    base.clone(),
                    PromptBody::Plan {
                        awaiting_feedback: false,
                    },
                );
                (base, discord_components(vec![plan_buttons(&token)]))
            }
            PromptKind::Permission => {
                let mut prompt = format_permission_prompt(tool_name, description, input, true);
                let always = describe_suggestions(suggestions).map(|desc| {
                    let (label, line) = always_allow_label(
                        &desc,
                        DISCORD_BUTTON_LABEL_MAX_CHARS,
                        TextStyle::Discord,
                    );
                    if let Some(line) = line {
                        prompt.push_str("\n\n");
                        prompt.push_str(&line);
                    }
                    label
                });
                let components =
                    self.build_permission_components(session_id, &request_id, always.as_deref());
                (prompt, components)
            }
        };
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::PermissionPrompt {
                channel_id: channel_id.to_owned(),
                request_id,
                text,
                components,
            })
            .await;
    }

    /// Buttons for a regular permission prompt. "Always" is offered only when the engine
    /// suggested rules (`always_label` describes them).
    pub(super) fn build_permission_components(
        &mut self,
        session_id: Uuid,
        request_id: &str,
        always_label: Option<&str>,
    ) -> Value {
        let longest = encode_perm_custom_id(DiscordPermAction::Always, session_id, request_id);
        let (once_id, always_id, deny_id) = if longest.len() <= DISCORD_CUSTOM_ID_MAX_CHARS {
            (
                encode_perm_custom_id(DiscordPermAction::Once, session_id, request_id),
                longest,
                encode_perm_custom_id(DiscordPermAction::Deny, session_id, request_id),
            )
        } else {
            if self.perm_aliases.len() >= MAX_PERM_ALIASES {
                self.perm_aliases.clear();
            }
            let alias: String = Uuid::new_v4()
                .simple()
                .to_string()
                .chars()
                .take(12)
                .collect();
            self.perm_aliases
                .insert(alias.clone(), (session_id, request_id.to_owned()));
            (
                format!("perm:once:ref:{alias}"),
                format!("perm:always:ref:{alias}"),
                format!("perm:deny:ref:{alias}"),
            )
        };

        let mut buttons = vec![json!({
            "type": 2,
            "style": 3,
            "label": "Allow",
            "custom_id": once_id
        })];
        if let Some(label) = always_label {
            buttons.push(json!({
                "type": 2,
                "style": 1,
                "label": label,
                "custom_id": always_id
            }));
        }
        buttons.push(json!({
            "type": 2,
            "style": 4,
            "label": "Deny",
            "custom_id": deny_id
        }));
        json!([{ "type": 1, "components": buttons }])
    }

    /// Clears a prompt resolved elsewhere (or withdrawn): edits its message with `note` and
    /// removes the buttons. A prompt still queued or in flight is dropped from the retry
    /// queue and cleared as soon as it lands.
    pub(super) async fn close_prompt_message(&mut self, request_id: String, note: String) {
        if let Some((channel_id, message_id, text)) = self.perm_messages.remove(&request_id) {
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::ClearPermissionButtons {
                    channel_id,
                    message_id,
                    content: Some(compose_message(&text, Some(&note), DISCORD_CHUNK_LIMIT)),
                })
                .await;
            return;
        }
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions.insert(request_id.clone(), note);
        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::DropPermissionPrompt { request_id })
            .await;
    }

    pub(super) async fn on_permission_decision(
        &mut self,
        request_id: String,
        behavior: &PermissionBehavior,
    ) {
        let note = match self.prompts.remove(&request_id) {
            Some(prompt) => remote_decision_note(&prompt, behavior, TextStyle::Discord),
            None => format!("**Decision:** {}", permission_decision_label(behavior)),
        };
        if self.resolved_permissions.contains_key(&request_id)
            && !self.perm_messages.contains_key(&request_id)
        {
            // Answered from this channel while the prompt was in flight: keep that note.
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
    pub(super) async fn handle_prompt_interaction(
        &mut self,
        interaction: DiscordInteractionCreate,
        channel_id: String,
        token: &str,
        action: PromptAction,
    ) {
        let Some(request_id) = self.prompts.request_for_token(token) else {
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content: "This prompt expired or was already answered.".to_owned(),
                })
                .await;
            return;
        };
        if let Some(message) = interaction.message.as_ref()
            && !self.perm_messages.contains_key(&request_id)
            && let Some(prompt) = self.prompts.get(&request_id)
        {
            self.perm_messages.insert(
                request_id.clone(),
                (
                    channel_id.clone(),
                    message.id.clone(),
                    prompt.base_text.clone(),
                ),
            );
        }
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_action(action))
        else {
            return;
        };
        if let PromptUpdate::Invalid(hint) = update {
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content: hint,
                })
                .await;
            return;
        }
        let respond = InteractionReply {
            id: interaction.id,
            token: interaction.token,
        };
        self.apply_prompt_update(&request_id, &channel_id, update, Some(respond))
            .await;
    }

    /// Sends the daemon frame for a completed prompt and refreshes its message: through the
    /// interaction response for button presses, or by editing the message (plus a short
    /// confirmation reply) for text replies.
    pub(super) async fn apply_prompt_update(
        &mut self,
        request_id: &str,
        channel_id: &str,
        update: PromptUpdate,
        interaction: Option<InteractionReply>,
    ) {
        let from_text = interaction.is_none();
        let frame = match &update {
            PromptUpdate::Answered(answers) => {
                let Some(prompt) = self.prompts.get(request_id) else {
                    return;
                };
                Some(ClientFrame::AnswerQuestion {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    answers: answers.clone(),
                })
            }
            PromptUpdate::PlanDecision(behavior) => {
                let Some(prompt) = self.prompts.get(request_id) else {
                    return;
                };
                Some(ClientFrame::RespondPermission {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    behavior: behavior.clone(),
                })
            }
            PromptUpdate::Progress | PromptUpdate::AwaitingFeedback => None,
            PromptUpdate::Invalid(hint) => {
                if from_text {
                    self.reply(channel_id, hint.clone()).await;
                }
                return;
            }
        };

        if let Some(frame) = frame {
            let Some(prompt) = self.prompts.remove(request_id) else {
                return;
            };
            let note = prompt.outcome_note(&update, TextStyle::Discord);
            self.note_request_channel(channel_id);
            self.send_ws(frame).await;
            match interaction {
                Some(reply) => {
                    let base = self
                        .perm_messages
                        .remove(request_id)
                        .map_or(prompt.base_text, |(_, _, text)| text);
                    self.mark_resolved_locally(request_id);
                    let _ = self
                        .discord_out_tx
                        .send(DiscordOutbound::InteractionUpdate {
                            interaction_id: reply.id,
                            interaction_token: reply.token,
                            content: compose_message(&base, Some(&note), DISCORD_CHUNK_LIMIT),
                            components: None,
                        })
                        .await;
                }
                None => {
                    self.close_prompt_message(request_id.to_owned(), note).await;
                    self.mark_resolved_locally(request_id);
                    let text = match update {
                        PromptUpdate::PlanDecision(PermissionBehavior::Reject { .. }) => {
                            "Feedback sent; the agent keeps planning."
                        }
                        PromptUpdate::PlanDecision(_) => "Plan decision sent.",
                        _ => "Answer sent.",
                    };
                    self.reply(channel_id, text).await;
                }
            }
            return;
        }

        // Still open: re-render progress and remaining buttons.
        let Some(prompt) = self.prompts.get(request_id) else {
            return;
        };
        let status = prompt.status_text(TextStyle::Discord);
        let content = compose_message(&prompt.base_text, status.as_deref(), DISCORD_CHUNK_LIMIT);
        let components = prompt_components(prompt);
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
        match interaction {
            Some(reply) => {
                let _ = self
                    .discord_out_tx
                    .send(DiscordOutbound::InteractionUpdate {
                        interaction_id: reply.id,
                        interaction_token: reply.token,
                        content,
                        components: Some(components),
                    })
                    .await;
            }
            None => {
                if let Some((msg_channel, message_id, _)) = self.perm_messages.get(request_id) {
                    let _ = self
                        .discord_out_tx
                        .send(DiscordOutbound::EditMessage {
                            channel_id: msg_channel.clone(),
                            message_id: message_id.clone(),
                            content,
                            components,
                        })
                        .await;
                }
                if let Some(waiting) = waiting {
                    self.reply(channel_id, waiting).await;
                }
            }
        }
    }

    /// A prompt answered from this channel: a late `PermissionDecision` must not overwrite
    /// the answer note (and a still in-flight prompt is cleared when it lands).
    pub(super) fn mark_resolved_locally(&mut self, request_id: &str) {
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        self.resolved_permissions
            .entry(request_id.to_owned())
            .or_insert_with(|| "**Answered.**".to_owned());
    }

    /// Takes a plain text message as the answer of a pending question / plan feedback in
    /// this channel. Returns `false` (message is chat as usual) when nothing is pending here.
    pub(super) async fn try_answer_prompt(
        &mut self,
        channel_id: &str,
        reply_to: Option<&str>,
        text: &str,
    ) -> bool {
        if self.prompts.len() == 0 || !is_answer_candidate(text) {
            return false;
        }
        let replied = reply_to.and_then(|mid| {
            self.perm_messages
                .iter()
                .find(|(_, (c, m, _))| c == channel_id && m == mid)
                .map(|(id, _)| id.clone())
        });
        let chat = channel_id.to_owned();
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
        self.apply_prompt_update(&request_id, channel_id, update, None)
            .await;
        true
    }

    pub(super) fn resolve_perm_custom_id(&self, data: &str) -> Option<DiscordPermCallback> {
        if let Some(decoded) = decode_perm_custom_id(data) {
            return Some(decoded);
        }
        let mut parts = data.splitn(4, ':');
        if parts.next()? != "perm" {
            return None;
        }
        let action = DiscordPermAction::parse_str(parts.next()?)?;
        if parts.next()? != "ref" {
            return None;
        }
        let alias = parts.next()?;
        let (session_id, request_id) = self.perm_aliases.get(alias)?;
        Some(DiscordPermCallback {
            action,
            session_id: *session_id,
            request_id: request_id.clone(),
        })
    }

    pub(super) async fn handle_interaction(&mut self, interaction: DiscordInteractionCreate) {
        if interaction.kind != 3 {
            return;
        }
        let Some(ref channel_id) = interaction.channel_id else {
            return;
        };
        if !self.check_authorized(channel_id) {
            return;
        }
        if !is_sender_authorized(
            &self.config.allowed_user_ids,
            interaction.guild_id.is_none(),
            interaction.invoker_id(),
        ) {
            warn!(channel_id = %channel_id, "rejected Discord interaction from a user not in allowed_user_ids");
            return;
        }
        self.channel_is_dm
            .insert(channel_id.trim().to_owned(), interaction.guild_id.is_none());
        let Some(custom_id) = interaction
            .data
            .as_ref()
            .and_then(|d| d.custom_id.as_deref())
        else {
            return;
        };

        if let Some((token, action)) = decode_needs_button(custom_id) {
            let content = match self.needs_tokens.item_id(token).map(str::to_owned) {
                Some(item_id) => {
                    let label = action.kind().label();
                    let channel_id = channel_id.clone();
                    self.request_needs_act(&channel_id, item_id, action).await;
                    format!("{label}…")
                }
                None => "This list is outdated; send `/needs` again.".to_owned(),
            };
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content,
                })
                .await;
            return;
        }

        if let Some((token, action)) = decode_prompt_action(custom_id) {
            let token = token.to_owned();
            let channel_id = channel_id.clone();
            self.handle_prompt_interaction(interaction, channel_id, &token, action)
                .await;
            return;
        }

        let Some(parsed) = self.resolve_perm_custom_id(custom_id) else {
            warn!(
                custom_id,
                "invalid or expired Discord permission interaction"
            );
            let _ = self
                .discord_out_tx
                .send(DiscordOutbound::InteractionEphemeral {
                    interaction_id: interaction.id,
                    interaction_token: interaction.token,
                    content: "Permission request expired or invalid.".to_owned(),
                })
                .await;
            return;
        };

        self.perm_messages.remove(&parsed.request_id);
        self.send_ws(ClientFrame::RespondPermission {
            session_id: parsed.session_id,
            request_id: parsed.request_id,
            behavior: parsed.action.to_behavior(),
        })
        .await;

        let base_content = interaction
            .message
            .as_ref()
            .and_then(|m| m.content.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Permission request");
        let updated_content = format!("{base_content}\n\n**Decision:** {}", parsed.action.label());

        let _ = self
            .discord_out_tx
            .send(DiscordOutbound::InteractionUpdate {
                interaction_id: interaction.id,
                interaction_token: interaction.token,
                content: updated_content,
                components: None,
            })
            .await;
    }
}
