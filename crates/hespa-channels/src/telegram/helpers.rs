use super::*;

// ============================================================================
// Pure Helpers (Auth, Routing, Chunking, Callback Data, Commands)
// ============================================================================

/// Returns `true` only when `chat_id` is explicitly present in `allowed_chat_ids`.
///
/// An empty allowlist rejects every sender so a fresh install is safe by default.
#[must_use]
pub fn is_chat_authorized(allowed_chat_ids: &[i64], chat_id: i64) -> bool {
    !allowed_chat_ids.is_empty() && allowed_chat_ids.contains(&chat_id)
}

/// Parses an optional `@botname` prefix from an incoming Telegram message.
///
/// If the trimmed message begins with `@<name>`, returns `(<name>, <rest>)`;
/// otherwise routes the full trimmed message to `default_bot`.
#[must_use]
pub fn parse_bot_routing<'a>(text: &'a str, default_bot: &'a str) -> (&'a str, &'a str) {
    crate::common::parse_bot_routing(text, default_bot)
}

/// Splits `text` into UTF-8 safe chunks each containing at most `max_chars`
/// Unicode scalar values (defaulting to at least 1 if `max_chars == 0`).
///
/// Prefers breaking after a newline or space in the second half of a chunk for
/// cleaner readability in Telegram while remaining completely lossless
/// (`chunks.concat() == text`).
#[must_use]
pub fn split_telegram_message(text: &str, max_chars: usize) -> Vec<String> {
    crate::common::split_message(text, max_chars)
}

/// Outbound queue chunker: Telegram-sized chunks of `text`.
pub(super) fn telegram_chunks(text: &str) -> Vec<String> {
    split_telegram_message(text, TELEGRAM_CHUNK_LIMIT)
}

/// Inline keyboard for prompt buttons: each group (question / plan) starts a new row, with
/// at most two buttons per row so longer labels stay readable on phones.
pub(super) fn telegram_keyboard(groups: Vec<Vec<PromptButton>>) -> InlineKeyboardMarkup {
    let inline_keyboard = groups
        .iter()
        .flat_map(|group| group.chunks(2))
        .map(|row| {
            row.iter()
                .map(|b| InlineKeyboardButton {
                    text: b.label.clone(),
                    callback_data: b.data.clone(),
                })
                .collect()
        })
        .collect();
    InlineKeyboardMarkup { inline_keyboard }
}

/// Inline keyboard for the `/needs` list: one row per item (its one-tap actions).
pub(super) fn needs_keyboard(groups: Vec<Vec<PromptButton>>) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup {
        inline_keyboard: groups
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|b| InlineKeyboardButton {
                        text: b.label,
                        callback_data: b.data,
                    })
                    .collect()
            })
            .collect(),
    }
}

/// Interactive permission action encoded on Telegram inline buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermAction {
    Once,
    Always,
    Deny,
}

impl PermAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }

    #[must_use]
    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "once" => Some(Self::Once),
            "always" => Some(Self::Always),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_behavior(self) -> PermissionBehavior {
        match self {
            Self::Once => PermissionBehavior::AllowOnce,
            Self::Always => PermissionBehavior::AllowAlways,
            Self::Deny => PermissionBehavior::Reject {
                reason: Some("Denied via Telegram".to_owned()),
            },
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Once => "Allowed once",
            Self::Always => "Always allowed",
            Self::Deny => "Denied",
        }
    }
}

/// Decoded permission callback payload from an inline keyboard button press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermCallback {
    pub action: PermAction,
    pub session_id: Uuid,
    pub request_id: String,
}

/// Encodes an inline button callback payload as `perm:<action>:<sid>:<req_id>`.
///
/// Uses compact 32-char hex UUID (`session_id.simple()`) to conserve Telegram's
/// 64-byte `callback_data` budget.
#[must_use]
pub fn encode_perm_callback(action: PermAction, session_id: Uuid, request_id: &str) -> String {
    format!(
        "perm:{}:{}:{request_id}",
        action.as_str(),
        session_id.simple()
    )
}

/// Decodes a `perm:<action>:<sid>:<req_id>` callback payload.
///
/// Accepts both compact (32-char) and hyphenated (36-char) UUIDs for `<sid>`
/// and preserves any colons inside `<req_id>`.
#[must_use]
pub fn decode_perm_callback(data: &str) -> Option<PermCallback> {
    let mut parts = data.splitn(4, ':');
    let prefix = parts.next()?;
    if prefix != "perm" {
        return None;
    }
    let action = PermAction::parse_str(parts.next()?)?;
    let sid_str = parts.next()?;
    let request_id = parts.next()?;
    if request_id.is_empty() {
        return None;
    }
    let session_id = Uuid::parse_str(sid_str).ok()?;
    Some(PermCallback {
        action,
        session_id,
        request_id: request_id.to_owned(),
    })
}

/// Built-in Telegram slash commands handled directly by the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramCommand {
    Bots,
    Threads { bot_name: Option<String> },
    Thread { title: String },
    Main,
    Stop { target_bot: Option<String> },
    Model { arg: String },
    Effort { arg: String },
    Mode { arg: String },
    Memory { query: String },
    Goal { arg: String },
    Loop { arg: String },
    Btw { question: String },
    Bg { prompt: String },
    Kanban { arg: String },
    Save { arg: String },
    Needs { arg: String },
    Voice { arg: String },
    Status,
    Help,
}

/// Parses a built-in bridge command (`/bots`, `/threads`, `/thread <title>`,
/// `/main`, `/stop`, `/cancel`, `/model`, `/effort`, `/mode`, `/memory`, `/goal`,
/// `/loop`, `/btw`, `/bg`, `/kanban`, `/save`, `/needs`, `/voice`, `/status`, `/help`, `/start`).
///
/// Whether `text` is a command for another bot (`/cmd@other_bot`): Telegram delivers those
/// to every bot in a group. `own` is this bot's username (unknown = not for another bot).
#[must_use]
pub fn command_for_other_bot(text: &str, own: Option<&str>) -> bool {
    let Some(own) = own.map(|u| u.trim().trim_start_matches('@')) else {
        return false;
    };
    let Some(rest) = text.trim_start().strip_prefix('/') else {
        return false;
    };
    let head = rest.split(char::is_whitespace).next().unwrap_or_default();
    head.split_once('@')
        .is_some_and(|(_, target)| !target.eq_ignore_ascii_case(own))
}

/// Handles Telegram's optional `@botusername` suffix (e.g. `/bots@hespa_bot`).
/// Returns `None` for normal text and unrecognized slash commands so engine
/// slash commands can pass through to the bot.
#[must_use]
pub fn parse_command(text: &str) -> Option<TelegramCommand> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }

    let split_idx = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let raw_cmd = &trimmed[..split_idx];
    let cmd = raw_cmd.split('@').next().unwrap_or(raw_cmd);
    let arg = trimmed[split_idx..].trim();

    match cmd.to_ascii_lowercase().as_str() {
        "/bots" => Some(TelegramCommand::Bots),
        "/threads" => {
            let bot_name = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(TelegramCommand::Threads { bot_name })
        }
        "/thread" => Some(TelegramCommand::Thread {
            title: arg.to_owned(),
        }),
        "/main" => Some(TelegramCommand::Main),
        "/stop" | "/cancel" => {
            let target_bot = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(TelegramCommand::Stop { target_bot })
        }
        "/model" => Some(TelegramCommand::Model {
            arg: arg.to_owned(),
        }),
        "/effort" => Some(TelegramCommand::Effort {
            arg: arg.to_owned(),
        }),
        "/mode" => Some(TelegramCommand::Mode {
            arg: arg.to_owned(),
        }),
        "/memory" => Some(TelegramCommand::Memory {
            query: arg.to_owned(),
        }),
        "/goal" => Some(TelegramCommand::Goal {
            arg: arg.to_owned(),
        }),
        "/loop" => Some(TelegramCommand::Loop {
            arg: arg.to_owned(),
        }),
        "/btw" => Some(TelegramCommand::Btw {
            question: arg.to_owned(),
        }),
        "/bg" => Some(TelegramCommand::Bg {
            prompt: arg.to_owned(),
        }),
        "/kanban" => Some(TelegramCommand::Kanban {
            arg: arg.to_owned(),
        }),
        "/save" => Some(TelegramCommand::Save {
            arg: arg.to_owned(),
        }),
        "/needs" => Some(TelegramCommand::Needs {
            arg: arg.to_owned(),
        }),
        "/voice" => Some(TelegramCommand::Voice {
            arg: arg.to_owned(),
        }),
        "/status" => Some(TelegramCommand::Status),
        "/help" | "/start" => Some(TelegramCommand::Help),
        _ => None,
    }
}

/// Formats an inbox (`PostfachItem`) digest for Telegram push delivery.
#[must_use]
pub(super) fn format_postfach_digest(
    item: &PostfachItem,
    bot_name: Option<&str>,
    priority: hespa_proto::NotifyPriority,
) -> String {
    let badge = match priority.channel_badge() {
        "" => String::new(),
        b => format!("{b} · "),
    };
    let header = match bot_name {
        Some(name) => format!("{badge}Inbox — @{name}"),
        None => format!("{badge}Inbox"),
    };
    let summary = item.summary.trim();
    if summary.is_empty() {
        format!("{header}\n{}", item.title)
    } else {
        format!("{header}\n{}\n\n{summary}", item.title)
    }
}

/// Formats targeted job output (`ChannelDelivery`) for Telegram (plain text; long
/// bodies are chunked by the sender).
#[must_use]
pub(super) fn format_channel_delivery(
    delivery: &ChannelDelivery,
    bot_name: Option<&str>,
) -> String {
    let title = delivery.title.trim();
    let header = match (title.is_empty(), bot_name) {
        (false, Some(name)) => format!("{title} — @{name}"),
        (false, None) => title.to_owned(),
        (true, Some(name)) => format!("@{name}"),
        (true, None) => "Hespa".to_owned(),
    };
    let body = delivery.text.trim();
    if body.is_empty() {
        header
    } else {
        format!("{header}\n\n{body}")
    }
}
