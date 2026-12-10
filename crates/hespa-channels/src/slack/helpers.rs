use super::*;

// ============================================================================
// Pure Helpers (Auth, Mention Stripping, Routing, Chunking, Commands, Block Kit)
// ============================================================================

/// Returns `true` only when `channel_id` is explicitly present in `allowed_channel_ids`.
///
/// An empty allowlist rejects every incoming channel (fail-closed until paired).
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

/// Strips leading Slack `<@U...>` / `<@W...>` user mentions from `app_mention` messages
/// so `@bot` routing and `/commands` work cleanly when the Slack app is mentioned.
#[must_use]
pub fn strip_slack_mentions(text: &str) -> &str {
    let mut rest = text.trim();
    while let Some(after_open) = rest.strip_prefix("<@") {
        let Some(close_idx) = after_open.find('>') else {
            break;
        };
        let inner = &after_open[..close_idx];
        if inner.is_empty()
            || !inner
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '|' || c == '-')
        {
            break;
        }
        rest = after_open[close_idx + 1..].trim_start_matches([':', ',', ' ', '\t']);
    }
    rest
}

/// Parses an optional `@botname` prefix from an incoming Slack message (after stripping
/// Slack `<@U...>` mentions).
#[must_use]
pub fn parse_bot_routing<'a>(text: &'a str, default_bot: &'a str) -> (&'a str, &'a str) {
    crate::common::parse_bot_routing(strip_slack_mentions(text), default_bot)
}

/// Splits `text` into UTF-8 safe chunks preserving fenced code blocks across boundaries.
#[must_use]
pub fn split_slack_message(text: &str, max_chars: usize) -> Vec<String> {
    crate::common::split_message(text, max_chars)
}

/// Outbound queue chunker: Slack-sized chunks of `text`.
pub(super) fn slack_chunks(text: &str) -> Vec<String> {
    split_slack_message(text, SLACK_CHUNK_LIMIT)
}

/// Interactive permission action encoded in Slack Block Kit button `value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlackPermAction {
    Once,
    Always,
    Deny,
}

impl SlackPermAction {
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
                reason: Some("Denied via Slack".to_owned()),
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

/// Decoded permission button payload from a Slack `block_actions` interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackPermPayload {
    pub action: SlackPermAction,
    pub session_id: Uuid,
    pub request_id: String,
}

/// Encodes a Slack Block Kit button value as `perm:<action>:<sid>:<req_id>`.
#[must_use]
pub fn encode_perm_value(action: SlackPermAction, session_id: Uuid, request_id: &str) -> String {
    format!(
        "perm:{}:{}:{request_id}",
        action.as_str(),
        session_id.simple()
    )
}

/// Decodes a Slack Block Kit button value `perm:<action>:<sid>:<req_id>`.
#[must_use]
pub fn decode_perm_value(value: &str) -> Option<SlackPermPayload> {
    let mut parts = value.splitn(4, ':');
    if parts.next()? != "perm" {
        return None;
    }
    let action = SlackPermAction::parse_str(parts.next()?)?;
    let sid = Uuid::parse_str(parts.next()?).ok()?;
    let request_id = parts.next()?;
    if request_id.is_empty() {
        return None;
    }
    Some(SlackPermPayload {
        action,
        session_id: sid,
        request_id: request_id.to_owned(),
    })
}

/// Builds Slack Block Kit blocks for an interactive permission prompt (section + buttons).
///
/// The "Always" button is offered only when the engine suggested rules; `always_label`
/// carries its (description-bearing) label.
#[must_use]
pub fn build_permission_blocks(
    prompt_text: &str,
    session_id: Uuid,
    request_id: &str,
    always_label: Option<&str>,
) -> Value {
    let section_text = crate::common::truncate_chars(prompt_text, SLACK_SECTION_MAX_CHARS);
    let mut elements = vec![json!({
        "type": "button",
        "text": { "type": "plain_text", "text": "Allow Once" },
        "style": "primary",
        "action_id": "hespa_perm_once",
        "value": encode_perm_value(SlackPermAction::Once, session_id, request_id)
    })];
    if let Some(label) = always_label {
        elements.push(json!({
            "type": "button",
            "text": { "type": "plain_text", "text": label },
            "action_id": "hespa_perm_always",
            "value": encode_perm_value(SlackPermAction::Always, session_id, request_id)
        }));
    }
    elements.push(json!({
        "type": "button",
        "text": { "type": "plain_text", "text": "Deny" },
        "style": "danger",
        "action_id": "hespa_perm_deny",
        "value": encode_perm_value(SlackPermAction::Deny, session_id, request_id)
    }));
    json!([
        {
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": section_text
            }
        },
        {
            "type": "actions",
            "block_id": format!("hespa_perm_{}", session_id.simple()),
            "elements": elements
        }
    ])
}

/// Builds Block Kit blocks for a question / plan prompt: the text section plus one `actions`
/// block per button group (question / plan), within Slack's element and block limits.
#[must_use]
pub(super) fn build_prompt_blocks(text: &str, token: &str, groups: &[Vec<PromptButton>]) -> Value {
    let mut blocks = vec![json!({
        "type": "section",
        "text": {
            "type": "mrkdwn",
            "text": crate::common::truncate_chars(text, SLACK_SECTION_MAX_CHARS)
        }
    })];
    for (gi, group) in groups
        .iter()
        .enumerate()
        .take(SLACK_MAX_BLOCKS.saturating_sub(1))
    {
        let elements: Vec<Value> = group
            .iter()
            .take(SLACK_MAX_ACTION_ELEMENTS)
            .enumerate()
            .map(|(bi, b)| {
                let mut el = json!({
                    "type": "button",
                    "text": { "type": "plain_text", "text": b.label },
                    "action_id": format!("hespa_prompt_{gi}_{bi}"),
                    "value": b.data,
                });
                if b.style == ButtonStyle::Primary {
                    el["style"] = json!("primary");
                }
                el
            })
            .collect();
        if elements.is_empty() {
            continue;
        }
        blocks.push(json!({
            "type": "actions",
            "block_id": format!("hespa_prompt_{token}_{gi}"),
            "elements": elements,
        }));
    }
    Value::Array(blocks)
}

/// Current blocks of an open question / plan prompt (progress included).
pub(super) fn open_prompt_blocks(prompt: &PendingPrompt<SlackTarget>) -> (String, Value) {
    let status = prompt.status_text(TextStyle::Slack);
    let text = compose_message(
        &prompt.base_text,
        status.as_deref(),
        SLACK_SECTION_MAX_CHARS,
    );
    let groups = match &prompt.body {
        PromptBody::Question { questions, answers } => question_buttons(
            &prompt.token,
            questions,
            answers,
            SLACK_BUTTON_LABEL_MAX_CHARS,
        ),
        PromptBody::Plan { .. } => vec![plan_buttons(&prompt.token)],
    };
    let blocks = build_prompt_blocks(&text, &prompt.token, &groups);
    (text, blocks)
}

/// Blocks of a closed prompt: its text plus the outcome note, no buttons.
#[must_use]
pub(super) fn build_closed_prompt_blocks(base_text: &str, note: &str) -> (String, Value) {
    let text = compose_message(base_text, Some(note), SLACK_SECTION_MAX_CHARS);
    let blocks = json!([
        {
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": text
            }
        }
    ]);
    (text, blocks)
}

/// Builds a resolved Block Kit message payload with all interactive buttons removed.
#[must_use]
pub fn build_resolved_permission_blocks(base_text: &str, decision_label: &str) -> Value {
    let summary = format!(
        "{}\n\n*Decision:* {decision_label}",
        crate::common::truncate_chars(base_text.trim(), 2_700)
    );
    json!([
        {
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": summary
            }
        }
    ])
}

/// Builds the mandatory Socket Mode envelope acknowledgment JSON payload.
#[must_use]
pub fn build_envelope_ack(envelope_id: &str) -> String {
    json!({ "envelope_id": envelope_id }).to_string()
}

/// Built-in Slack slash-style commands handled directly by the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlackCommand {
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

/// Parses a built-in Hespa slash command (after stripping any leading Slack `<@U...>` mention).
#[must_use]
pub fn parse_command(text: &str) -> Option<SlackCommand> {
    let trimmed = strip_slack_mentions(text);
    if !trimmed.starts_with('/') {
        return None;
    }

    let split_idx = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let cmd = &trimmed[..split_idx];
    let arg = trimmed[split_idx..].trim();

    match cmd.to_ascii_lowercase().as_str() {
        "/bots" => Some(SlackCommand::Bots),
        "/threads" => {
            let bot_name = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(SlackCommand::Threads { bot_name })
        }
        "/thread" => Some(SlackCommand::Thread {
            title: arg.to_owned(),
        }),
        "/main" => Some(SlackCommand::Main),
        "/stop" | "/cancel" => {
            let target_bot = if arg.is_empty() {
                None
            } else {
                Some(arg.trim_start_matches('@').to_owned())
            };
            Some(SlackCommand::Stop { target_bot })
        }
        "/model" => Some(SlackCommand::Model {
            arg: arg.to_owned(),
        }),
        "/effort" => Some(SlackCommand::Effort {
            arg: arg.to_owned(),
        }),
        "/mode" => Some(SlackCommand::Mode {
            arg: arg.to_owned(),
        }),
        "/memory" => Some(SlackCommand::Memory {
            query: arg.to_owned(),
        }),
        "/goal" => Some(SlackCommand::Goal {
            arg: arg.to_owned(),
        }),
        "/loop" => Some(SlackCommand::Loop {
            arg: arg.to_owned(),
        }),
        "/btw" => Some(SlackCommand::Btw {
            question: arg.to_owned(),
        }),
        "/bg" => Some(SlackCommand::Bg {
            prompt: arg.to_owned(),
        }),
        "/kanban" => Some(SlackCommand::Kanban {
            arg: arg.to_owned(),
        }),
        "/save" => Some(SlackCommand::Save {
            arg: arg.to_owned(),
        }),
        "/needs" => Some(SlackCommand::Needs {
            arg: arg.to_owned(),
        }),
        "/voice" => Some(SlackCommand::Voice {
            arg: arg.to_owned(),
        }),
        "/status" => Some(SlackCommand::Status),
        "/help" => Some(SlackCommand::Help),
        _ => None,
    }
}

/// Formats a Postfach / Inbox item as a compact Slack digest.
#[must_use]
pub fn format_postfach_digest(
    item: &PostfachItem,
    bot_name: Option<&str>,
    priority: hespa_proto::NotifyPriority,
) -> String {
    let source = bot_name.map(|n| format!(" [@{n}]")).unwrap_or_default();
    let badge = match priority.channel_badge() {
        "" => String::new(),
        b => format!("{b} · "),
    };
    let summary = item.summary.trim();
    if summary.is_empty() {
        format!("*{badge}Inbox{source}:* {}", item.title)
    } else {
        format!("*{badge}Inbox{source}:* {}\n{summary}", item.title)
    }
}

/// Escapes Slack's control characters (`&`, `<`, `>`) so job output cannot trigger
/// `<!channel>`-style mentions or links.
pub(super) fn slack_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Formats targeted job output (`ChannelDelivery`) for Slack (mrkdwn, escaped; long
/// bodies are chunked by the sender).
#[must_use]
pub fn format_channel_delivery(delivery: &ChannelDelivery, bot_name: Option<&str>) -> String {
    let source = bot_name.map(|n| format!(" [@{n}]")).unwrap_or_default();
    let title = slack_escape(delivery.title.trim());
    let header = if title.is_empty() {
        format!("*Hespa{source}*")
    } else {
        format!("*{title}*{source}")
    };
    let body = slack_escape(delivery.text.trim());
    if body.is_empty() {
        header
    } else {
        format!("{header}\n{body}")
    }
}

/// Slack direct-message channel ids start with `D`.
pub(super) fn is_slack_dm_channel(channel_id: &str) -> bool {
    channel_id.trim().starts_with('D')
}
