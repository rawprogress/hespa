//! Channel bridges for Hespa (Telegram long-polling, Discord Gateway v10, Slack Socket Mode,
//! inline/Block Kit permission buttons, media/voice, durable outbound retry queue, burst debounce,
//! and fail-closed DM pairing).
//!
//! Bridges connect to the local Hespa daemon over WebSocket (`/ws`) using the
//! exact same `ClientFrame` / `ServerFrame` wire protocol as the TUI — zero
//! duplicated agent or session logic.

pub(crate) mod common;
pub mod discord;
pub mod slack;
pub mod telegram;

use std::path::PathBuf;

use hespa_proto::{DiscordConfig, SlackConfig, TelegramConfig};
use thiserror::Error;

pub use common::{CollectDebouncer, OutboundEntry, OutboundQueue};
pub use discord::DiscordBridge;
pub use slack::SlackBridge;
pub use telegram::TelegramBridge;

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
