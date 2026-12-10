use super::*;

impl BridgeState {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn forward_permission_request(
        &mut self,
        chat_id: i64,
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

        match PromptKind::of(tool_name, input) {
            PromptKind::Question => {
                let questions = parse_questions(input);
                let base = compose_message(
                    &render_question_text(&questions, TextStyle::Plain),
                    None,
                    TELEGRAM_PROMPT_BASE_MAX_CHARS,
                );
                let answers = vec![None; questions.len()];
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    chat_id,
                    base.clone(),
                    PromptBody::Question {
                        questions: questions.clone(),
                        answers: answers.clone(),
                    },
                );
                let markup = telegram_keyboard(question_buttons(
                    &token,
                    &questions,
                    &answers,
                    TELEGRAM_BUTTON_LABEL_MAX_CHARS,
                ));
                self.reply_with_markup(chat_id, base, markup, Some(request_id))
                    .await;
            }
            PromptKind::Plan => {
                let base = render_plan_text(
                    plan_markdown(input),
                    TextStyle::Plain,
                    TELEGRAM_PLAN_MAX_CHARS,
                );
                let token = self.prompts.track(
                    session_id,
                    &request_id,
                    chat_id,
                    base.clone(),
                    PromptBody::Plan {
                        awaiting_feedback: false,
                    },
                );
                let markup = telegram_keyboard(vec![plan_buttons(&token)]);
                self.reply_with_markup(chat_id, base, markup, Some(request_id))
                    .await;
            }
            PromptKind::Permission => {
                let mut prompt = format_permission_prompt(tool_name, description, input, false);
                let always = describe_suggestions(suggestions).map(|desc| {
                    let (label, line) = always_allow_label(
                        &desc,
                        TELEGRAM_BUTTON_LABEL_MAX_CHARS,
                        TextStyle::Plain,
                    );
                    if let Some(line) = line {
                        prompt.push_str("\n\n");
                        prompt.push_str(&line);
                    }
                    label
                });
                let markup =
                    self.build_permission_keyboard(session_id, &request_id, always.as_deref());
                self.reply_with_markup(chat_id, prompt, markup, Some(request_id))
                    .await;
            }
        }
    }

    /// Inline keyboard for a regular permission prompt. "Always" is offered only when the
    /// engine suggested rules (`always_label`), on its own row so its description stays readable.
    pub(super) fn build_permission_keyboard(
        &mut self,
        session_id: Uuid,
        request_id: &str,
        always_label: Option<&str>,
    ) -> InlineKeyboardMarkup {
        let longest = encode_perm_callback(PermAction::Always, session_id, request_id);
        let (once_data, always_data, deny_data) = if longest.len() <= TELEGRAM_CALLBACK_MAX_BYTES {
            (
                encode_perm_callback(PermAction::Once, session_id, request_id),
                longest,
                encode_perm_callback(PermAction::Deny, session_id, request_id),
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

        let mut inline_keyboard = vec![vec![
            InlineKeyboardButton {
                text: "Allow Once".to_owned(),
                callback_data: once_data,
            },
            InlineKeyboardButton {
                text: "Deny".to_owned(),
                callback_data: deny_data,
            },
        ]];
        if let Some(label) = always_label {
            inline_keyboard.push(vec![InlineKeyboardButton {
                text: label.to_owned(),
                callback_data: always_data,
            }]);
        }
        InlineKeyboardMarkup { inline_keyboard }
    }

    /// Clears a prompt resolved elsewhere (or withdrawn): edits its message with `note`
    /// (or only removes the buttons when `note` is `None`). A prompt still queued or in flight
    /// is dropped from the retry queue and cleared as soon as it lands.
    pub(super) async fn close_prompt_message(&mut self, request_id: String, note: Option<String>) {
        if let Some((chat_id, message_id, text)) = self.perm_messages.remove(&request_id) {
            match note {
                Some(note) => {
                    self.edit_message(
                        chat_id,
                        message_id,
                        compose_message(&text, Some(&note), TELEGRAM_CHUNK_LIMIT),
                        None,
                    )
                    .await;
                }
                None => self.clear_reply_markup(chat_id, message_id).await,
            }
            return;
        }
        if self.resolved_permissions.len() >= MAX_SEEN_PERMISSIONS {
            self.resolved_permissions.clear();
        }
        match note {
            Some(note) => {
                self.resolved_permissions
                    .insert(request_id.clone(), Some(note));
            }
            None => {
                self.resolved_permissions
                    .entry(request_id.clone())
                    .or_insert(None);
            }
        }
        let _ = self
            .tg_out_tx
            .send(TgOutbound::DropPermissionPrompt { request_id })
            .await;
    }

    pub(super) async fn on_permission_decision(
        &mut self,
        request_id: String,
        behavior: &PermissionBehavior,
    ) {
        let note = self
            .prompts
            .remove(&request_id)
            .map(|p| remote_decision_note(&p, behavior, TextStyle::Plain));
        self.close_prompt_message(request_id, note).await;
    }

    pub(super) async fn on_permission_cancelled(&mut self, request_id: String, reason: &str) {
        self.prompts.remove(&request_id);
        self.close_prompt_message(request_id, Some(withdrawn_note(reason)))
            .await;
    }

    /// Button press on a question or plan prompt.
    pub(super) async fn handle_prompt_callback(
        &mut self,
        callback_id: String,
        chat_id: i64,
        message_id: Option<i64>,
        token: &str,
        action: PromptAction,
    ) {
        let Some(request_id) = self.prompts.request_for_token(token) else {
            self.answer_callback(
                callback_id,
                Some("This prompt expired or was already answered.".to_owned()),
            )
            .await;
            if let Some(message_id) = message_id {
                self.clear_reply_markup(chat_id, message_id).await;
            }
            return;
        };
        if let Some(message_id) = message_id {
            self.remember_prompt_message(&request_id, chat_id, message_id);
        }
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_action(action))
        else {
            return;
        };
        let toast = match &update {
            PromptUpdate::Answered(_) => "Answer sent.".to_owned(),
            PromptUpdate::Progress => "Saved. Answer the remaining questions.".to_owned(),
            PromptUpdate::PlanDecision(PermissionBehavior::AllowAlways) => {
                "Plan approved (auto-accept edits).".to_owned()
            }
            PromptUpdate::PlanDecision(PermissionBehavior::AllowOnce) => {
                "Plan approved (review edits manually).".to_owned()
            }
            PromptUpdate::PlanDecision(PermissionBehavior::Reject { .. }) => {
                "Keep planning.".to_owned()
            }
            PromptUpdate::AwaitingFeedback => "Send your feedback as your next message.".to_owned(),
            PromptUpdate::Invalid(hint) => hint.clone(),
        };
        self.answer_callback(callback_id, Some(toast)).await;
        self.apply_prompt_update(&request_id, chat_id, update, false)
            .await;
    }

    /// Records the on-screen message of a prompt (when the send confirmation was missed).
    pub(super) fn remember_prompt_message(
        &mut self,
        request_id: &str,
        chat_id: i64,
        message_id: i64,
    ) {
        if self.perm_messages.contains_key(request_id) {
            return;
        }
        if let Some(prompt) = self.prompts.get(request_id) {
            let text = prompt.base_text.clone();
            self.perm_messages
                .insert(request_id.to_owned(), (chat_id, message_id, text));
        }
    }

    /// Sends the daemon frame for a completed prompt and refreshes its message. `from_text`
    /// adds a short confirmation reply (button presses get a callback toast instead).
    pub(super) async fn apply_prompt_update(
        &mut self,
        request_id: &str,
        chat_id: i64,
        update: PromptUpdate,
        from_text: bool,
    ) {
        match update {
            PromptUpdate::Answered(ref answers) => {
                let Some(prompt) = self.prompts.remove(request_id) else {
                    return;
                };
                let note = prompt.outcome_note(&update, TextStyle::Plain);
                self.note_request_chat(chat_id);
                self.send_ws(ClientFrame::AnswerQuestion {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    answers: answers.clone(),
                })
                .await;
                self.close_prompt_message(request_id.to_owned(), Some(note))
                    .await;
                if from_text {
                    self.reply(chat_id, "Answer sent.").await;
                }
            }
            PromptUpdate::PlanDecision(ref behavior) => {
                let Some(prompt) = self.prompts.remove(request_id) else {
                    return;
                };
                let note = prompt.outcome_note(&update, TextStyle::Plain);
                self.note_request_chat(chat_id);
                self.send_ws(ClientFrame::RespondPermission {
                    session_id: prompt.session_id,
                    request_id: request_id.to_owned(),
                    behavior: behavior.clone(),
                })
                .await;
                self.close_prompt_message(request_id.to_owned(), Some(note))
                    .await;
                if from_text {
                    self.reply(chat_id, "Feedback sent; the agent keeps planning.")
                        .await;
                }
            }
            PromptUpdate::Progress | PromptUpdate::AwaitingFeedback => {
                self.refresh_prompt_message(request_id).await;
                if from_text
                    && let Some(prompt) = self.prompts.get(request_id)
                    && let PromptBody::Question { questions, answers } = &prompt.body
                {
                    let waiting: Vec<String> = answers
                        .iter()
                        .enumerate()
                        .filter(|(_, a)| a.is_none())
                        .map(|(i, _)| (i + 1).to_string())
                        .collect();
                    self.reply(
                        chat_id,
                        format!(
                            "Saved. Still waiting for question {} of {}.",
                            waiting.join(", "),
                            questions.len()
                        ),
                    )
                    .await;
                }
            }
            PromptUpdate::Invalid(hint) => {
                if from_text {
                    self.reply(chat_id, hint).await;
                }
            }
        }
    }

    /// Re-renders an open prompt's message with its progress and remaining buttons.
    pub(super) async fn refresh_prompt_message(&mut self, request_id: &str) {
        let Some(prompt) = self.prompts.get(request_id) else {
            return;
        };
        let Some((chat_id, message_id, _)) = self.perm_messages.get(request_id).cloned() else {
            return;
        };
        let status = prompt.status_text(TextStyle::Plain);
        let text = compose_message(&prompt.base_text, status.as_deref(), TELEGRAM_CHUNK_LIMIT);
        let markup = match &prompt.body {
            PromptBody::Question { questions, answers } => telegram_keyboard(question_buttons(
                &prompt.token,
                questions,
                answers,
                TELEGRAM_BUTTON_LABEL_MAX_CHARS,
            )),
            PromptBody::Plan { .. } => telegram_keyboard(vec![plan_buttons(&prompt.token)]),
        };
        self.edit_message(chat_id, message_id, text, Some(markup))
            .await;
    }

    /// Takes a plain text message as the answer of a pending question / plan feedback in
    /// this chat. Returns `false` (message is chat as usual) when nothing is pending here.
    pub(super) async fn try_answer_prompt(
        &mut self,
        chat_id: i64,
        reply_to: Option<i64>,
        text: &str,
    ) -> bool {
        if self.prompts.len() == 0 || !is_answer_candidate(text) {
            return false;
        }
        let replied = reply_to.and_then(|mid| {
            self.perm_messages
                .iter()
                .find(|(_, (c, m, _))| *c == chat_id && *m == mid)
                .map(|(id, _)| id.clone())
        });
        let Some(request_id) = self.prompts.text_target(&chat_id, replied.as_deref()) else {
            return false;
        };
        let Some(update) = self
            .prompts
            .get_mut(&request_id)
            .map(|p| p.apply_text(text))
        else {
            return false;
        };
        self.apply_prompt_update(&request_id, chat_id, update, true)
            .await;
        true
    }

    pub(super) fn resolve_perm_callback(&self, data: &str) -> Option<PermCallback> {
        if let Some(decoded) = decode_perm_callback(data) {
            return Some(decoded);
        }
        let mut parts = data.splitn(4, ':');
        if parts.next()? != "perm" {
            return None;
        }
        let action = PermAction::parse_str(parts.next()?)?;
        if parts.next()? != "ref" {
            return None;
        }
        let alias = parts.next()?;
        let (session_id, request_id) = self.perm_aliases.get(alias)?;
        Some(PermCallback {
            action,
            session_id: *session_id,
            request_id: request_id.clone(),
        })
    }
}
