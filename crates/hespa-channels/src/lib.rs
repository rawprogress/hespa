//! Channel bridges for Hespa (Telegram long-polling, Discord Gateway v10, Slack Socket Mode,
//! inline/Block Kit permission buttons, media/voice, durable outbound retry queue, burst debounce,
//! and fail-closed DM pairing).
//!
//! Bridges connect to the local Hespa daemon over WebSocket (`/ws`) using the
//! exact same `ClientFrame` / `ServerFrame` wire protocol as the TUI — zero
//! duplicated agent or session logic.

pub(crate) mod common;
pub mod discord;
pub(crate) mod interactive;
pub(crate) mod needs;
pub mod outbound;
pub mod slack;
pub mod telegram;

use std::path::PathBuf;

use hespa_proto::{DiscordConfig, SlackConfig, TelegramConfig};
use thiserror::Error;

pub use common::CollectDebouncer;
pub use discord::DiscordBridge;
pub use outbound::{
    DeadLetter, OutboundEntry, OutboundItem, OutboundKind, OutboundQueue, RetryOutcome,
};
pub use slack::SlackBridge;
pub use telegram::TelegramBridge;

/// Sender-level authorization inside a chat/channel that already passed the chat allowlist.
///
/// A direct message has exactly one human, so the chat allowlist alone authorizes it. In shared
/// chats (groups, servers, channels) a non-empty `allowed_user_ids` restricts who may send
/// prompts, run commands, or answer permission prompts; an unknown sender then fails closed.
/// An empty list keeps chat-level authorization (every member of an allowed chat may act).
pub fn is_sender_authorized<T: PartialEq>(
    allowed_user_ids: &[T],
    is_dm: bool,
    sender: Option<&T>,
) -> bool {
    if is_dm || allowed_user_ids.is_empty() {
        return true;
    }
    sender.is_some_and(|s| allowed_user_ids.contains(s))
}

/// Errors returned by channel bridges.
#[derive(Debug, Error)]
pub enum ChannelError {
    #[error("bot token environment variable `{env_var}` is not set or empty")]
    MissingBotToken { env_var: String },

    #[error("channel HTTP error: {0}")]
    Http(String),

    #[error("Telegram API returned error: {description}")]
    TelegramApi { description: String },

    #[error("Discord API returned error: {description}")]
    DiscordApi { description: String },

    #[error("Slack API returned error: {description}")]
    SlackApi { description: String },

    #[error("channel I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("voice transcription failed: {0}")]
    Transcription(String),

    #[error("WebSocket bridge error: {0}")]
    WebSocket(String),

    /// HTTP 429 that persisted through the in-call retries; `retry_after_secs` is the last
    /// server hint (unclamped) so the durable outbound queue can honor it.
    #[error("{service} rate limit persisted: {description}")]
    RateLimited {
        service: &'static str,
        description: String,
        retry_after_secs: Option<f64>,
    },
}

impl ChannelError {
    /// Server-provided `retry_after` hint carried by a rate-limit error, if any.
    #[must_use]
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        match self {
            Self::RateLimited {
                retry_after_secs: Some(secs),
                ..
            } if secs.is_finite() && *secs > 0.0 => {
                Some(std::time::Duration::from_secs_f64(secs.min(86_400.0)))
            }
            _ => None,
        }
    }
}

/// Starts the Telegram long-polling bridge connected to the local Hespa daemon.
///
/// Reads the bot token exclusively from `std::env::var(&config.bot_token_env)`
/// and enforces strict sender authorization against `config.allowed_chat_ids`.
pub async fn run_telegram_bridge(
    ws_url: String,
    config: TelegramConfig,
    media_dir: PathBuf,
) -> Result<(), ChannelError> {
    run_telegram_bridge_with_debounce(ws_url, config, media_dir, 0).await
}

/// Starts the Telegram long-polling bridge with an explicit `collect_debounce_ms` window.
pub async fn run_telegram_bridge_with_debounce(
    ws_url: String,
    config: TelegramConfig,
    media_dir: PathBuf,
    collect_debounce_ms: u64,
) -> Result<(), ChannelError> {
    let bridge = TelegramBridge::new(ws_url, config, media_dir)?.with_debounce(collect_debounce_ms);
    bridge.run().await
}

/// Starts the Discord Gateway v10 bridge connected to the local Hespa daemon.
///
/// Reads the bot token exclusively from `std::env::var(&config.bot_token_env)`
/// and enforces strict channel authorization against `config.allowed_channel_ids`.
pub async fn run_discord_bridge(ws_url: String, config: DiscordConfig) -> Result<(), ChannelError> {
    let bridge = DiscordBridge::new(ws_url, config)?;
    bridge.run().await
}

/// Starts the Discord Gateway v10 bridge with an explicit `media_dir` for inbound
/// attachments (typically `<data_dir>/media`).
pub async fn run_discord_bridge_with_media(
    ws_url: String,
    config: DiscordConfig,
    media_dir: PathBuf,
) -> Result<(), ChannelError> {
    run_discord_bridge_with_options(ws_url, config, media_dir, 0).await
}

/// Starts the Discord Gateway v10 bridge with explicit `media_dir` and `collect_debounce_ms`.
pub async fn run_discord_bridge_with_options(
    ws_url: String,
    config: DiscordConfig,
    media_dir: PathBuf,
    collect_debounce_ms: u64,
) -> Result<(), ChannelError> {
    let bridge = DiscordBridge::with_media_dir(ws_url, config, media_dir)?
        .with_debounce(collect_debounce_ms);
    bridge.run().await
}

/// Starts the Slack Socket Mode bridge connected to the local Hespa daemon.
pub async fn run_slack_bridge(
    ws_url: String,
    config: SlackConfig,
    data_dir: PathBuf,
) -> Result<(), ChannelError> {
    run_slack_bridge_with_debounce(ws_url, config, data_dir, 0).await
}

/// Starts the Slack Socket Mode bridge with an explicit `collect_debounce_ms` window.
pub async fn run_slack_bridge_with_debounce(
    ws_url: String,
    config: SlackConfig,
    data_dir: PathBuf,
    collect_debounce_ms: u64,
) -> Result<(), ChannelError> {
    let bridge = SlackBridge::new(ws_url, config, data_dir)?.with_debounce(collect_debounce_ms);
    bridge.run().await
}

#[cfg(test)]
mod sender_auth_tests {
    use super::is_sender_authorized;

    #[test]
    fn sender_allowlist_applies_to_shared_chats_only_and_fails_closed() {
        let allowed = vec!["U1".to_owned()];
        let u1 = "U1".to_owned();
        let u2 = "U2".to_owned();
        assert!(is_sender_authorized(&allowed, false, Some(&u1)));
        assert!(!is_sender_authorized(&allowed, false, Some(&u2)));
        assert!(!is_sender_authorized(&allowed, false, None));
        // DMs are authorized by the chat allowlist alone.
        assert!(is_sender_authorized(&allowed, true, Some(&u2)));
        // Empty list keeps chat-level authorization.
        assert!(is_sender_authorized::<String>(&[], false, None));
    }
}
