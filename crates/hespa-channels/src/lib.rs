//! Channel bridges for Hespa (Telegram long-polling, Discord Gateway v10, Slack Socket Mode,
//! inline/Block Kit permission buttons, media/voice, durable outbound retry queue, burst debounce,
//! and fail-closed DM pairing).
//!
//! Bridges connect to the local Hespa daemon over WebSocket (`/ws`) using the
//! exact same `ClientFrame` / `ServerFrame` wire protocol as the TUI — zero
//! duplicated agent or session logic.

pub mod chat_core;
pub(crate) mod common;
mod continuity;
pub mod discord;
pub mod email;
pub(crate) mod interactive;
pub mod matrix;
pub(crate) mod needs;
pub mod outbound;
pub mod signal;
pub mod slack;
pub mod telegram;
mod tg_format;
mod voice_reply;

#[cfg(test)]
mod real_server;

#[cfg(test)]
mod proptests;

use std::path::PathBuf;

use hespa_proto::{
    ChannelRoute, DiscordConfig, EmailConfig, MatrixConfig, SignalConfig, SlackConfig,
    TelegramConfig,
};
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

    #[error("Matrix API returned error: {errcode}: {description}")]
    MatrixApi {
        errcode: String,
        description: String,
    },

    #[error("signal-cli error: {0}")]
    Signal(String),

    #[error("email error: {0}")]
    Email(String),

    /// Invalid or incomplete channel configuration (fatal: the bridge does not retry).
    #[error("channel configuration error: {0}")]
    Config(String),

    #[error("channel I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("voice transcription failed: {0}")]
    Transcription(String),

    #[error("WebSocket bridge error: {0}")]
    WebSocket(String),

    /// The platform permanently refused the message (e.g. SMTP `5xx`): retrying cannot help,
    /// so the durable outbound queue dead-letters it right away.
    #[error("{service} permanently rejected the message: {description}")]
    Rejected {
        service: &'static str,
        description: String,
    },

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
    /// Whether retrying the same message can never succeed ([`Self::Rejected`]).
    #[must_use]
    pub const fn is_permanent(&self) -> bool {
        matches!(self, Self::Rejected { .. })
    }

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

/// Credentials of the Matrix bridge, resolved by the daemon (env var or `secret:` ref).
#[derive(Debug, Clone, Default)]
pub struct MatrixSecrets {
    pub access_token: Option<String>,
    pub password: Option<String>,
}

/// Shared startup options of the Matrix, Signal and Email bridges.
#[derive(Debug, Clone)]
pub struct BridgeOptions {
    /// Local daemon WebSocket URL (`ws://127.0.0.1:<port>/ws`).
    pub ws_url: String,
    /// Hespa data dir: outbound queues (`outbound-<channel>.jsonl`), media (`media/`).
    pub data_dir: PathBuf,
    /// `[[routes]]` for this channel.
    pub routes: Vec<ChannelRoute>,
    /// `collect_debounce_ms` burst coalescing window (0 = off).
    pub collect_debounce_ms: u64,
    /// Voice transcriber override (tests); `None` uses the daemon's shared `[voice]` one.
    pub voice: Option<std::sync::Arc<hespa_voice::Transcriber>>,
}

/// Starts the Matrix bridge (Client-Server API, `/sync` long-poll) against the local daemon.
pub async fn run_matrix_bridge(
    options: BridgeOptions,
    config: MatrixConfig,
    secrets: MatrixSecrets,
) -> Result<(), ChannelError> {
    matrix::run(options, config, secrets).await
}

/// Starts the Signal bridge (`signal-cli` JSON-RPC) against the local daemon.
pub async fn run_signal_bridge(
    options: BridgeOptions,
    config: SignalConfig,
) -> Result<(), ChannelError> {
    signal::run(options, config).await
}

/// Starts the Email bridge (IMAP IDLE + SMTP) against the local daemon. `password` is the
/// resolved IMAP/SMTP password.
pub async fn run_email_bridge(
    options: BridgeOptions,
    config: EmailConfig,
    password: String,
) -> Result<(), ChannelError> {
    email::run(options, config, password).await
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
