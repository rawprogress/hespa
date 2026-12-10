use super::*;

// ============================================================================
// Pure Helpers (Auth, Routing, Chunking, Commands, Gateway Parsing)
// ============================================================================

/// Returns `true` only when `channel_id` is explicitly present in `allowed_channel_ids`.
///
/// An empty allowlist rejects every incoming channel so a fresh install is safe
/// by default until paired.
#[must_use]
pub fn is_channel_authorized(allowed_channel_ids: &[String], channel_id: &str) -> bool {
    let trimmed = channel_id.trim();
    if trimmed.is_empty() || allowed_channel_ids.is_empty() {
        return false;
    }
    allowed_channel_ids
        .iter()
        .any(|allowed| allowed.trim() == trimmed)
}

/// Parses an optional `@botname` prefix from an incoming Discord message.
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
/// cleaner readability in Discord while remaining completely lossless
/// (`chunks.concat() == text`).
#[must_use]
pub fn split_discord_message(text: &str, max_chars: usize) -> Vec<String> {
    crate::common::split_message(text, max_chars)
}

/// Outbound queue chunker: Discord-sized chunks of `text`.
pub(super) fn discord_chunks(text: &str) -> Vec<String> {
    split_discord_message(text, DISCORD_CHUNK_LIMIT)
}

/// Built-in Discord slash-style commands handled directly by the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordCommand {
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
/// `/loop`, `/btw`, `/bg`, `/kanban`, `/save`, `/needs`, `/voice`, `/status`, `/help`).
///
/// Returns `None` for normal text and unrecognized slash commands so engine
/// slash commands can pass through to the bot.
#[must_use]
pub fn parse_command(text: &str) -> Option<DiscordCommand> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }

    let split_idx = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let cmd = &trimmed[..split_idx];
    let arg = trimmed[split_idx..].trim();

    match cmd.to_ascii_lowercase().as_str() {
        "/bots" => Some(DiscordCommand::Bots),
        "/threads" => {
            let bot_name = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(DiscordCommand::Threads { bot_name })
        }
        "/thread" => Some(DiscordCommand::Thread {
            title: arg.to_owned(),
        }),
        "/main" => Some(DiscordCommand::Main),
        "/stop" | "/cancel" => {
            let target_bot = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(DiscordCommand::Stop { target_bot })
        }
        "/model" => Some(DiscordCommand::Model {
            arg: arg.to_owned(),
        }),
        "/effort" => Some(DiscordCommand::Effort {
            arg: arg.to_owned(),
        }),
        "/mode" => Some(DiscordCommand::Mode {
            arg: arg.to_owned(),
        }),
        "/memory" => Some(DiscordCommand::Memory {
            query: arg.to_owned(),
        }),
        "/goal" => Some(DiscordCommand::Goal {
            arg: arg.to_owned(),
        }),
        "/loop" => Some(DiscordCommand::Loop {
            arg: arg.to_owned(),
        }),
        "/btw" => Some(DiscordCommand::Btw {
            question: arg.to_owned(),
        }),
        "/bg" => Some(DiscordCommand::Bg {
            prompt: arg.to_owned(),
        }),
        "/kanban" => Some(DiscordCommand::Kanban {
            arg: arg.to_owned(),
        }),
        "/save" => Some(DiscordCommand::Save {
            arg: arg.to_owned(),
        }),
        "/needs" => Some(DiscordCommand::Needs {
            arg: arg.to_owned(),
        }),
        "/voice" => Some(DiscordCommand::Voice {
            arg: arg.to_owned(),
        }),
        "/status" => Some(DiscordCommand::Status),
        "/help" => Some(DiscordCommand::Help),
        _ => None,
    }
}

/// Discord action rows for prompt buttons: each group (question / plan) starts a new row,
/// within Discord's limits of 5 rows with 5 buttons each (overflowing options stay
/// answerable by number in a text reply).
pub(super) fn discord_components(groups: Vec<Vec<PromptButton>>) -> Value {
    let rows: Vec<Value> = groups
        .iter()
        .flat_map(|group| group.chunks(DISCORD_MAX_BUTTONS_PER_ROW))
        .take(DISCORD_MAX_ACTION_ROWS)
        .map(|row| {
            let buttons: Vec<Value> = row
                .iter()
                .map(|b| {
                    json!({
                        "type": 2,
                        "style": match b.style {
                            ButtonStyle::Primary => 1,
                            ButtonStyle::Secondary => 2,
                        },
                        "label": b.label,
                        "custom_id": b.data,
                    })
                })
                .collect();
            json!({ "type": 1, "components": buttons })
        })
        .collect();
    Value::Array(rows)
}

/// Current buttons of an open question / plan prompt.
pub(super) fn prompt_components(prompt: &crate::interactive::PendingPrompt<String>) -> Value {
    match &prompt.body {
        PromptBody::Question { questions, answers } => discord_components(question_buttons(
            &prompt.token,
            questions,
            answers,
            DISCORD_BUTTON_LABEL_MAX_CHARS,
        )),
        PromptBody::Plan { .. } => discord_components(vec![plan_buttons(&prompt.token)]),
    }
}

/// Interaction to answer with an `UPDATE_MESSAGE` response.
#[derive(Debug)]
pub(super) struct InteractionReply {
    pub(super) id: String,
    pub(super) token: String,
}

/// Interactive permission action encoded on Discord Message ActionRow buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordPermAction {
    Once,
    Always,
    Deny,
}

impl DiscordPermAction {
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
                reason: Some("Denied via Discord".to_owned()),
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

/// Decoded permission button custom_id payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordPermCallback {
    pub action: DiscordPermAction,
    pub session_id: Uuid,
    pub request_id: String,
}

/// Encodes a Discord button `custom_id` as `perm:<action>:<sid>:<req_id>`.
#[must_use]
pub fn encode_perm_custom_id(
    action: DiscordPermAction,
    session_id: Uuid,
    request_id: &str,
) -> String {
    format!(
        "perm:{}:{}:{request_id}",
        action.as_str(),
        session_id.simple()
    )
}

/// Decodes a `perm:<action>:<sid>:<req_id>` custom_id payload.
#[must_use]
pub fn decode_perm_custom_id(data: &str) -> Option<DiscordPermCallback> {
    let mut parts = data.splitn(4, ':');
    if parts.next()? != "perm" {
        return None;
    }
    let action = DiscordPermAction::parse_str(parts.next()?)?;
    let sid_str = parts.next()?;
    let request_id = parts.next()?;
    if request_id.is_empty() {
        return None;
    }
    let session_id = Uuid::parse_str(sid_str).ok()?;
    Some(DiscordPermCallback {
        action,
        session_id,
        request_id: request_id.to_owned(),
    })
}

/// Formats an inbox (`PostfachItem`) digest for Discord push delivery.
#[must_use]
pub fn format_postfach_digest(
    item: &PostfachItem,
    bot_name: Option<&str>,
    priority: hespa_proto::NotifyPriority,
) -> String {
    let badge = match priority.channel_badge() {
        "" => String::new(),
        b => format!("{b} · "),
    };
    let header = match bot_name {
        Some(name) => format!("**{badge}Inbox — @{name}**"),
        None => format!("**{badge}Inbox**"),
    };
    let summary = item.summary.trim();
    if summary.is_empty() {
        format!("{header}\n{}", item.title)
    } else {
        format!("{header}\n**{}**\n{summary}", item.title)
    }
}

/// Formats targeted job output (`ChannelDelivery`) for Discord (Markdown; long bodies are
/// chunked by the sender).
#[must_use]
pub fn format_channel_delivery(delivery: &ChannelDelivery, bot_name: Option<&str>) -> String {
    let title = delivery.title.trim();
    let header = match (title.is_empty(), bot_name) {
        (false, Some(name)) => format!("**{title}** — @{name}"),
        (false, None) => format!("**{title}**"),
        (true, Some(name)) => format!("**@{name}**"),
        (true, None) => "**Hespa**".to_owned(),
    };
    let body = delivery.text.trim();
    if body.is_empty() {
        header
    } else {
        format!("{header}\n{body}")
    }
}
