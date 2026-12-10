use super::*;

// ============================================================================
// Discord Gateway v10 Wire Types
// ============================================================================

/// Outer Discord Gateway v10 envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct GatewayPayload {
    pub op: u8,
    #[serde(default)]
    pub d: Option<Value>,
    #[serde(default)]
    pub s: Option<u64>,
    #[serde(default)]
    pub t: Option<String>,
}

/// Payload inside Gateway `op: 10` (Hello).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GatewayHello {
    pub heartbeat_interval: u64,
}

/// Minimal user info returned in Gateway `READY`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordUser {
    pub id: String,
    #[serde(default)]
    pub username: Option<String>,
}

/// Payload inside Gateway `READY` dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GatewayReady {
    pub user: DiscordUser,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub resume_gateway_url: Option<String>,
}

/// Component data inside a Discord `INTERACTION_CREATE` event (`type: 3`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionData {
    #[serde(default)]
    pub custom_id: Option<String>,
    #[serde(default)]
    pub component_type: Option<u8>,
}

/// Minimal message metadata attached to a component interaction.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionMessage {
    pub id: String,
    #[serde(default)]
    pub content: Option<String>,
}

/// Incoming Discord `INTERACTION_CREATE` dispatch payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionCreate {
    pub id: String,
    pub token: String,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Present for interactions inside a server; absent in DMs.
    #[serde(default)]
    pub guild_id: Option<String>,
    /// Invoking member (server interactions).
    #[serde(default)]
    pub member: Option<DiscordInteractionMember>,
    /// Invoking user (DM interactions).
    #[serde(default)]
    pub user: Option<DiscordAuthor>,
    #[serde(default)]
    pub data: Option<DiscordInteractionData>,
    #[serde(default)]
    pub message: Option<DiscordInteractionMessage>,
}

/// Guild member wrapper attached to server interactions.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordInteractionMember {
    #[serde(default)]
    pub user: Option<DiscordAuthor>,
}

impl DiscordInteractionCreate {
    /// The invoking user's ID (`member.user.id` in servers, `user.id` in DMs).
    #[must_use]
    pub fn invoker_id(&self) -> Option<&String> {
        self.member
            .as_ref()
            .and_then(|m| m.user.as_ref())
            .or(self.user.as_ref())
            .map(|u| &u.id)
    }
}

/// Inbound event delivered from the Discord Gateway actor to the bridge state loop.
#[derive(Debug)]
pub(super) enum DiscordGatewayEvent {
    Message(DiscordMessageCreate),
    Interaction(DiscordInteractionCreate),
}

/// Author metadata inside a Discord `MESSAGE_CREATE` event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordAuthor {
    pub id: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub bot: Option<bool>,
}

/// File or media attachment included in a Discord `MESSAGE_CREATE` dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordAttachment {
    pub id: String,
    pub filename: String,
    pub url: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub size: u64,
}

/// Incoming Discord `MESSAGE_CREATE` dispatch payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordMessageCreate {
    pub id: String,
    pub channel_id: String,
    #[serde(default)]
    pub guild_id: Option<String>,
    pub author: DiscordAuthor,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<DiscordAttachment>,
    /// Set when the message replies to another message.
    #[serde(default)]
    pub message_reference: Option<DiscordMessageReference>,
}

/// Reference to the message a Discord message replies to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DiscordMessageReference {
    #[serde(default)]
    pub message_id: Option<String>,
}

/// Parses a raw Discord Gateway JSON frame and returns `Some(msg)` if it is a
/// non-bot, non-self `MESSAGE_CREATE` dispatch event.
#[must_use]
pub fn parse_gateway_message_create(
    raw: &str,
    self_user_id: Option<&str>,
) -> Option<DiscordMessageCreate> {
    let payload: GatewayPayload = serde_json::from_str(raw).ok()?;
    if payload.op != OP_DISPATCH || payload.t.as_deref() != Some("MESSAGE_CREATE") {
        return None;
    }
    let data = payload.d?;
    let msg: DiscordMessageCreate = serde_json::from_value(data).ok()?;
    if should_ignore_message(&msg, self_user_id) {
        return None;
    }
    Some(msg)
}

/// Returns `true` for bot-authored or self-authored Discord messages.
#[must_use]
pub fn should_ignore_message(msg: &DiscordMessageCreate, self_user_id: Option<&str>) -> bool {
    if msg.author.bot == Some(true) {
        return true;
    }
    self_user_id.is_some_and(|sid| sid == msg.author.id)
}

/// Builds a Discord Gateway `op: 1` (Heartbeat) JSON payload.
#[must_use]
pub fn build_heartbeat_payload(last_seq: Option<u64>) -> Value {
    json!({
        "op": OP_HEARTBEAT,
        "d": last_seq,
    })
}

/// Builds a Discord Gateway `op: 6` (Resume) JSON payload.
#[must_use]
pub fn build_resume_payload(token: &str, session_id: &str, seq: u64) -> Value {
    json!({
        "op": OP_RESUME,
        "d": {
            "token": token,
            "session_id": session_id,
            "seq": seq,
        }
    })
}

/// Ensures a Discord resume gateway URL carries the `v=10&encoding=json` query string.
#[must_use]
pub fn normalize_gateway_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.contains('?') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/?v=10&encoding=json")
    }
}

/// Parses a raw Discord Gateway JSON frame and returns `Some(interaction)` if it
/// is a Message Component (`type: 3`) `INTERACTION_CREATE` dispatch event.
#[must_use]
pub fn parse_gateway_interaction_create(raw: &str) -> Option<DiscordInteractionCreate> {
    let payload: GatewayPayload = serde_json::from_str(raw).ok()?;
    if payload.op != OP_DISPATCH || payload.t.as_deref() != Some("INTERACTION_CREATE") {
        return None;
    }
    let data = payload.d?;
    let interaction: DiscordInteractionCreate = serde_json::from_value(data).ok()?;
    if interaction.kind != 3 {
        return None;
    }
    Some(interaction)
}

/// Builds a Discord Gateway `op: 2` (Identify) JSON payload.
pub(super) fn build_identify_payload(token: &BotToken) -> Value {
    json!({
        "op": OP_IDENTIFY,
        "d": {
            "token": token.as_str(),
            "intents": DISCORD_INTENTS,
            "properties": {
                "os": std::env::consts::OS,
                "browser": "hespa",
                "device": "hespa",
            }
        }
    })
}
