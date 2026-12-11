use super::*;

// ============================================================================
// Socket Mode Envelope Parsing
// ============================================================================

/// Parsed Slack Socket Mode envelope delivered over WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlackSocketEvent {
    /// Inbound user message (`events_api` `message` or `app_mention`).
    Message(SlackInboundMessage),
    /// Block Kit permission button click (`interactive` `block_actions`).
    BlockAction(SlackBlockAction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackInboundMessage {
    pub channel_id: String,
    pub channel_type: Option<String>,
    pub user_id: String,
    pub text: String,
    pub ts: String,
    pub thread_ts: Option<String>,
    /// Audio files shared with the message (transcribed by the shared voice module).
    pub audio_files: Vec<SlackInboundFile>,
    /// The message addresses the bot: an `app_mention`, a `<@bot>` mention or a reply in a
    /// thread the bot started (mention gating in channels).
    pub addressed: bool,
}

/// An audio file attached to an inbound Slack message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackInboundFile {
    pub name: String,
    pub mimetype: Option<String>,
    pub url: String,
    pub size: u64,
}

impl SlackInboundMessage {
    /// Returns `true` when this message arrived in a direct message (`im` / `D...`).
    #[must_use]
    pub fn is_dm(&self) -> bool {
        self.channel_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("im"))
            || self.channel_id.starts_with('D')
    }

    /// Thread timestamp to reply under (existing thread or parent message ts for mentions in channels).
    #[must_use]
    pub fn reply_thread_ts(&self) -> Option<String> {
        if let Some(ref thread) = self.thread_ts {
            return Some(thread.clone());
        }
        if !self.is_dm() && !self.ts.is_empty() {
            return Some(self.ts.clone());
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackBlockAction {
    pub channel_id: String,
    pub message_ts: Option<String>,
    pub message_text: Option<String>,
    pub user_id: String,
    pub action_id: String,
    pub value: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct RawSocketEnvelope {
    #[serde(default)]
    envelope_id: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    payload: Value,
}

/// Parses a raw Slack Socket Mode WebSocket JSON frame into `(optional envelope_id, optional event, should_reconnect)`.
#[must_use]
pub fn parse_socket_envelope(raw: &str) -> (Option<String>, Option<SlackSocketEvent>, bool) {
    let Ok(env) = serde_json::from_str::<RawSocketEnvelope>(raw) else {
        return (None, None, false);
    };
    let envelope_id = env.envelope_id.filter(|id| !id.is_empty());

    match env.kind.as_str() {
        "disconnect" => (envelope_id, None, true),
        "hello" => (envelope_id, None, false),
        "events_api" => {
            let parsed = parse_events_api_payload(&env.payload);
            (envelope_id, parsed.map(SlackSocketEvent::Message), false)
        }
        "interactive" => {
            let parsed = parse_interactive_payload(&env.payload);
            (
                envelope_id,
                parsed.map(SlackSocketEvent::BlockAction),
                false,
            )
        }
        _ => (envelope_id, None, false),
    }
}

pub(super) fn parse_events_api_payload(payload: &Value) -> Option<SlackInboundMessage> {
    let event = payload.get("event")?;
    let event_type = event.get("type")?.as_str()?;
    if event_type != "message" && event_type != "app_mention" {
        return None;
    }

    // Ignore bot/system messages to prevent echo loops.
    if event.get("bot_id").is_some_and(|v| !v.is_null()) {
        return None;
    }
    if let Some(subtype) = event.get("subtype").and_then(Value::as_str)
        && subtype != "file_share"
    {
        return None;
    }

    let channel_id = event.get("channel")?.as_str()?.trim().to_owned();
    if channel_id.is_empty() {
        return None;
    }
    let user_id = event
        .get("user")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let text = event
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let ts = event
        .get("ts")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let thread_ts = event
        .get("thread_ts")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let channel_type = event
        .get("channel_type")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let audio_files = parse_audio_files(event);

    // The bot's own user id comes with every Events API envelope (`authorizations`).
    let bot_user_id = payload
        .get("authorizations")
        .and_then(Value::as_array)
        .and_then(|auths| {
            auths
                .iter()
                .find(|a| a.get("is_bot").and_then(Value::as_bool) == Some(true))
                .or_else(|| auths.first())
        })
        .and_then(|a| a.get("user_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let addressed = event_type == "app_mention"
        || bot_user_id.is_some_and(|bot| {
            text.contains(&format!("<@{bot}>"))
                || text.contains(&format!("<@{bot}|"))
                || event.get("parent_user_id").and_then(Value::as_str) == Some(bot)
        });

    Some(SlackInboundMessage {
        channel_id,
        channel_type,
        user_id,
        text,
        ts,
        thread_ts,
        audio_files,
        addressed,
    })
}

/// Audio entries of a message's `files` array (needs the `files:read` scope to download).
pub(super) fn parse_audio_files(event: &Value) -> Vec<SlackInboundFile> {
    let Some(files) = event.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    files
        .iter()
        .filter_map(|f| {
            let name = f
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("audio")
                .to_owned();
            let mimetype = f.get("mimetype").and_then(Value::as_str).map(str::to_owned);
            if !hespa_voice::is_audio(&name, mimetype.as_deref()) {
                return None;
            }
            let url = f
                .get("url_private_download")
                .or_else(|| f.get("url_private"))
                .and_then(Value::as_str)?
                .to_owned();
            let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
            Some(SlackInboundFile {
                name,
                mimetype,
                url,
                size,
            })
        })
        .collect()
}

pub(super) fn parse_interactive_payload(payload: &Value) -> Option<SlackBlockAction> {
    if payload.get("type").and_then(Value::as_str) != Some("block_actions") {
        return None;
    }
    let channel_id = payload
        .get("channel")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)?
        .trim()
        .to_owned();
    if channel_id.is_empty() {
        return None;
    }
    let user_id = payload
        .get("user")
        .and_then(|u| u.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let message_ts = payload
        .get("message")
        .and_then(|m| m.get("ts"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let message_text = payload
        .get("message")
        .and_then(|m| m.get("text"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let first_action = payload.get("actions")?.as_array()?.first()?;
    let action_id = first_action
        .get("action_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let value = first_action
        .get("value")
        .and_then(Value::as_str)?
        .to_owned();

    Some(SlackBlockAction {
        channel_id,
        message_ts,
        message_text,
        user_id,
        action_id,
        value,
    })
}
