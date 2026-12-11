use super::*;

// ============================================================================
// Telegram Bot API Wire Types & HTTP Client
// ============================================================================

#[derive(Debug, Deserialize)]
pub(super) struct TgResponseParameters {
    #[serde(default)]
    pub(super) retry_after: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub(super) struct TgApiResponse<T> {
    pub(super) ok: bool,
    pub(super) result: Option<T>,
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) error_code: Option<u16>,
    #[serde(default)]
    pub(super) parameters: Option<TgResponseParameters>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgUpdate {
    pub(super) update_id: i64,
    pub(super) message: Option<TgMessage>,
    pub(super) callback_query: Option<TgCallbackQuery>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgMessage {
    #[serde(default)]
    pub(super) message_id: Option<i64>,
    pub(super) chat: TgChat,
    #[serde(default)]
    pub(super) from: Option<TgUser>,
    #[serde(default)]
    pub(super) text: Option<String>,
    #[serde(default)]
    pub(super) caption: Option<String>,
    #[serde(default)]
    pub(super) photo: Option<Vec<TgPhotoSize>>,
    #[serde(default)]
    pub(super) voice: Option<TgVoice>,
    #[serde(default)]
    pub(super) document: Option<TgDocument>,
    #[serde(default)]
    pub(super) audio: Option<TgAudio>,
    #[serde(default)]
    pub(super) video: Option<TgVideo>,
    /// Shared by the messages of one album (several photos or files sent together).
    #[serde(default)]
    pub(super) media_group_id: Option<String>,
    /// The message this one replies to (prompt answers use its id; its text is quoted).
    #[serde(default)]
    pub(super) reply_to_message: Option<TgReplyRef>,
    #[serde(default)]
    pub(super) location: Option<TgLocation>,
    #[serde(default)]
    pub(super) venue: Option<TgVenue>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct TgReplyRef {
    pub(super) message_id: i64,
    /// Author of the replied-to message (mention gating: replies to the bot address it).
    #[serde(default)]
    pub(super) from: Option<TgUser>,
    #[serde(default)]
    pub(super) text: Option<String>,
    #[serde(default)]
    pub(super) caption: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgLocation {
    pub(super) latitude: f64,
    pub(super) longitude: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgVenue {
    pub(super) location: TgLocation,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) address: Option<String>,
}

/// Longest quote of a replied-to message passed to the agent.
pub(super) const MAX_REPLY_QUOTE_CHARS: usize = 400;

/// `> quoted` context for a reply to an earlier message (`None` without text).
pub(super) fn reply_context(reply: Option<&TgReplyRef>) -> Option<String> {
    let quoted = reply?.text.as_deref().or(reply?.caption.as_deref())?.trim();
    if quoted.is_empty() {
        return None;
    }
    let mut short: String = quoted.chars().take(MAX_REPLY_QUOTE_CHARS).collect();
    if quoted.chars().count() > MAX_REPLY_QUOTE_CHARS {
        short.push('…');
    }
    Some(
        short
            .lines()
            .map(|l| format!("> {l}"))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Prefixes `text` with the quoted message it replies to.
pub(super) fn with_reply_context(text: &str, reply: Option<&TgReplyRef>) -> String {
    match reply_context(reply) {
        Some(quote) => format!("In reply to:\n{quote}\n\n{text}"),
        None => text.to_owned(),
    }
}

/// A shared location or venue as text for the agent.
pub(super) fn location_text(
    location: Option<&TgLocation>,
    venue: Option<&TgVenue>,
) -> Option<String> {
    let (loc, name) = match (venue, location) {
        (Some(v), _) => {
            let name = [v.title.as_deref(), v.address.as_deref()]
                .into_iter()
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            (&v.location, Some(name).filter(|n| !n.is_empty()))
        }
        (None, Some(l)) => (l, None),
        (None, None) => return None,
    };
    let (lat, lon) = (loc.latitude, loc.longitude);
    let place = name.map(|n| format!("{n} ")).unwrap_or_default();
    Some(format!(
        "Shared location: {place}({lat:.6}, {lon:.6}) https://www.openstreetmap.org/?mlat={lat:.6}&mlon={lon:.6}#map=17/{lat:.6}/{lon:.6}"
    ))
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgDocument {
    pub(super) file_id: String,
    #[serde(default)]
    pub(super) file_name: Option<String>,
    #[serde(default)]
    pub(super) mime_type: Option<String>,
    #[serde(default)]
    pub(super) file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgAudio {
    pub(super) file_id: String,
    #[serde(default)]
    pub(super) file_name: Option<String>,
    #[serde(default)]
    pub(super) mime_type: Option<String>,
    #[serde(default)]
    pub(super) file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgVideo {
    pub(super) file_id: String,
    #[serde(default)]
    pub(super) file_name: Option<String>,
    #[serde(default)]
    pub(super) mime_type: Option<String>,
    #[serde(default)]
    pub(super) file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgChat {
    pub(super) id: i64,
    #[serde(default, rename = "type")]
    pub(super) chat_type: Option<String>,
    #[serde(default)]
    pub(super) username: Option<String>,
    #[serde(default)]
    pub(super) first_name: Option<String>,
}

impl TgChat {
    pub(super) fn is_private_dm(&self) -> bool {
        match self.chat_type.as_deref() {
            Some(kind) => kind.eq_ignore_ascii_case("private"),
            None => self.id > 0,
        }
    }

    pub(super) fn display_name(&self) -> String {
        if let Some(u) = self.username.as_deref().filter(|s| !s.trim().is_empty()) {
            format!("@{u}")
        } else if let Some(f) = self.first_name.as_deref().filter(|s| !s.trim().is_empty()) {
            f.to_owned()
        } else {
            format!("telegram:{}", self.id)
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgUser {
    pub(super) id: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgPhotoSize {
    pub(super) file_id: String,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgVoice {
    pub(super) file_id: String,
    #[serde(default)]
    pub(super) mime_type: Option<String>,
    #[serde(default)]
    pub(super) file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgCallbackQuery {
    pub(super) id: String,
    pub(super) from: TgUser,
    pub(super) message: Option<TgMessage>,
    pub(super) data: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct TgFile {
    pub(super) file_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct InlineKeyboardButton {
    pub(super) text: String,
    pub(super) callback_data: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct InlineKeyboardMarkup {
    pub(super) inline_keyboard: Vec<Vec<InlineKeyboardButton>>,
}
