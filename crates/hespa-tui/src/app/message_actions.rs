//! Per-message actions in the chat (`m` in the chat pane, `/msg`, the command menu):
//! copy, fork from here, rewind to here and edit & resend (the last user message).
//! Pure state; keys live in `input::modals_core`, rendering in `ui::modals_core`.

use hespa_proto::{Checkpoint, EventPayload};

use super::AppState;

/// Who wrote a chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
}

/// A user message or reply of the active session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub seq: i64,
    pub role: MessageRole,
    pub text: String,
}

/// What can be done with one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageAction {
    Copy,
    Fork,
    Rewind,
    EditResend,
}

impl MessageAction {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Fork => "Fork from here",
            Self::Rewind => "Rewind files to here",
            Self::EditResend => "Edit & resend",
        }
    }

    /// Shortcut key inside the actions popup.
    pub const fn key(self) -> char {
        match self {
            Self::Copy => 'c',
            Self::Fork => 'f',
            Self::Rewind => 'r',
            Self::EditResend => 'e',
        }
    }

    pub const fn hint(self) -> &'static str {
        match self {
            Self::Copy => "Copy the message text",
            Self::Fork => "New thread with the conversation up to this message",
            Self::Rewind => "Restore the workspace files to this point (asks first)",
            Self::EditResend => "Put the message back into the composer to edit and send",
        }
    }
}

impl AppState {
    /// User messages and replies of the active session, oldest first.
    pub fn chat_messages(&self) -> Vec<ChatMessage> {
        let Some(sid) = self.active_session_id() else {
            return Vec::new();
        };
        self.events_by_session
            .get(&sid)
            .map(|events| {
                events
                    .iter()
                    .filter_map(|ev| {
                        let (role, text) = match &ev.payload {
                            EventPayload::UserMessage { text, .. } => (MessageRole::User, text),
                            EventPayload::AssistantText { text, .. } => {
                                (MessageRole::Assistant, text)
                            }
                            _ => return None,
                        };
                        (!text.trim().is_empty()).then(|| ChatMessage {
                            seq: ev.seq,
                            role,
                            text: text.clone(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The message at `seq` of the active session.
    pub fn chat_message(&self, seq: i64) -> Option<ChatMessage> {
        self.chat_messages().into_iter().find(|m| m.seq == seq)
    }

    /// The message before (`forward = false`) or after `seq`, clamped to the ends.
    pub fn adjacent_chat_message(&self, seq: i64, forward: bool) -> Option<ChatMessage> {
        let messages = self.chat_messages();
        let pos = messages.iter().position(|m| m.seq == seq)?;
        let next = if forward {
            (pos + 1).min(messages.len().saturating_sub(1))
        } else {
            pos.saturating_sub(1)
        };
        messages.get(next).cloned()
    }

    /// `seq` of the newest user message of the active session.
    pub fn last_user_message_seq(&self) -> Option<i64> {
        self.chat_messages()
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .map(|m| m.seq)
    }

    /// Actions offered for the message at `seq` ("Edit & resend" only for the newest
    /// user message).
    pub fn message_actions_for(&self, seq: i64) -> Vec<MessageAction> {
        let mut actions = vec![
            MessageAction::Copy,
            MessageAction::Fork,
            MessageAction::Rewind,
        ];
        if self.last_user_message_seq() == Some(seq) {
            actions.push(MessageAction::EditResend);
        }
        actions
    }

    /// The checkpoint "Rewind to here" restores for `seq` (`None` while the session's
    /// checkpoints are not loaded, or when no turn started since).
    pub fn rewind_checkpoint_for(&self, seq: i64) -> Option<Checkpoint> {
        let sid = self.active_session_id()?;
        let checkpoints = self.checkpoints_by_session.get(&sid)?;
        Checkpoint::for_message(checkpoints, seq).cloned()
    }

    /// Whether the active session's checkpoints were loaded.
    pub fn checkpoints_loaded(&self) -> bool {
        self.active_session_id()
            .is_some_and(|sid| self.checkpoints_by_session.contains_key(&sid))
    }
}

/// One-line preview of a message for the actions popup.
pub fn message_preview(text: &str, max_chars: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    if line.chars().count() > max_chars {
        let cut: String = line.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        line.to_owned()
    }
}
