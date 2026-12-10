//! Live status of the channel bridges (Telegram, Discord, Slack, Matrix, Signal, Email).
//!
//! The daemon merges three sources: what is configured (set at startup), whether the bridge
//! holds a WebSocket connection to the daemon (its `hello` `client_name` is
//! `hespa-<channel>`), and what the bridge reports about its platform connection
//! (`report_channel_status`). Bridges that predate self-reporting show `connected` while their
//! daemon connection is up.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::Utc;
use hespa_proto::{ChannelKind, ChannelState, ChannelStatus, ChannelStatusReport};

/// What the daemon knows about one configured channel at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredChannel {
    pub channel: ChannelKind,
    pub allowed_chats: usize,
    pub routes: usize,
}

#[derive(Debug, Clone)]
struct Entry {
    status: ChannelStatus,
    /// Open daemon WebSocket connections of this bridge.
    connections: usize,
    /// The bridge reported its own platform state at least once.
    self_reported: bool,
}

/// Thread-safe channel status registry owned by the session manager.
#[derive(Debug, Default)]
pub struct ChannelRegistry {
    entries: Mutex<HashMap<ChannelKind, Entry>>,
}

/// Maps a bridge `hello` client name (`hespa-telegram`, …) to its channel.
pub fn channel_for_client(client_name: &str) -> Option<ChannelKind> {
    let name = client_name.strip_prefix("hespa-")?;
    ChannelKind::ALL.into_iter().find(|c| c.as_str() == name)
}

fn sort_key(channel: ChannelKind) -> usize {
    ChannelKind::ALL
        .iter()
        .position(|c| *c == channel)
        .unwrap_or(usize::MAX)
}

impl ChannelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn with_entries<R>(&self, f: impl FnOnce(&mut HashMap<ChannelKind, Entry>) -> R) -> R {
        let mut guard = match self.entries.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(&mut guard)
    }

    /// Replaces the configured channel set (daemon startup / config reload). Channels no
    /// longer configured drop back to `not_configured`.
    pub fn configure(&self, channels: &[ConfiguredChannel]) {
        self.with_entries(|entries| {
            entries.retain(|kind, entry| {
                channels.iter().any(|c| c.channel == *kind) || entry.connections > 0
            });
            for c in channels {
                let entry = entries.entry(c.channel).or_insert_with(|| Entry {
                    status: ChannelStatus::new(c.channel, ChannelState::Starting),
                    connections: 0,
                    self_reported: false,
                });
                entry.status.allowed_chats = c.allowed_chats;
                entry.status.routes = c.routes;
                if entry.status.state == ChannelState::NotConfigured {
                    entry.status.state = ChannelState::Starting;
                }
                entry.status.updated_at = Utc::now();
            }
        });
    }

    /// A bridge opened its daemon connection.
    pub fn bridge_connected(&self, channel: ChannelKind) {
        self.with_entries(|entries| {
            let entry = entries.entry(channel).or_insert_with(|| Entry {
                status: ChannelStatus::new(channel, ChannelState::Starting),
                connections: 0,
                self_reported: false,
            });
            entry.connections += 1;
            if !entry.self_reported {
                entry.status.state = ChannelState::Connected;
                entry.status.detail = None;
            }
            entry.status.updated_at = Utc::now();
        });
    }

    /// A bridge closed its daemon connection (it reconnects on its own, or it stopped).
    pub fn bridge_disconnected(&self, channel: ChannelKind) {
        self.with_entries(|entries| {
            if let Some(entry) = entries.get_mut(&channel) {
                entry.connections = entry.connections.saturating_sub(1);
                if entry.connections == 0 && entry.status.state != ChannelState::Failed {
                    entry.status.state = ChannelState::Starting;
                    entry.status.detail = Some("reconnecting to the daemon".to_owned());
                    entry.status.updated_at = Utc::now();
                }
            }
        });
    }

    /// A bridge task ended (with the error that stopped it, if any).
    pub fn bridge_stopped(&self, channel: ChannelKind, error: Option<String>) {
        self.with_entries(|entries| {
            let entry = entries.entry(channel).or_insert_with(|| Entry {
                status: ChannelStatus::new(channel, ChannelState::Failed),
                connections: 0,
                self_reported: false,
            });
            entry.status.state = ChannelState::Failed;
            entry.status.detail = Some(error.unwrap_or_else(|| "bridge stopped".to_owned()));
            entry.status.updated_at = Utc::now();
        });
    }

    /// Applies a bridge's self-reported platform status.
    pub fn report(&self, report: ChannelStatusReport) {
        self.with_entries(|entries| {
            let entry = entries.entry(report.channel).or_insert_with(|| Entry {
                status: ChannelStatus::new(report.channel, report.state),
                connections: 0,
                self_reported: true,
            });
            entry.self_reported = true;
            entry.status.state = report.state;
            entry.status.detail = report.detail;
            if report.account.is_some() {
                entry.status.account = report.account;
            }
            entry.status.outbound_pending = report.outbound_pending;
            if report.last_inbound_at.is_some() {
                entry.status.last_inbound_at = report.last_inbound_at;
            }
            entry.status.updated_at = Utc::now();
        });
    }

    /// Every channel in display order, unconfigured ones included.
    pub fn snapshot(&self) -> Vec<ChannelStatus> {
        let mut out = self.with_entries(|entries| {
            ChannelKind::ALL
                .into_iter()
                .map(|kind| match entries.get(&kind) {
                    Some(entry) => entry.status.clone(),
                    None => ChannelStatus::new(kind, ChannelState::NotConfigured),
                })
                .collect::<Vec<_>>()
        });
        out.sort_by_key(|s| sort_key(s.channel));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(reg: &ChannelRegistry, channel: ChannelKind) -> ChannelState {
        reg.snapshot()
            .into_iter()
            .find(|s| s.channel == channel)
            .map(|s| s.state)
            .unwrap_or(ChannelState::NotConfigured)
    }

    #[test]
    fn client_names_map_to_channels() {
        assert_eq!(
            channel_for_client("hespa-matrix"),
            Some(ChannelKind::Matrix)
        );
        assert_eq!(
            channel_for_client("hespa-telegram"),
            Some(ChannelKind::Telegram)
        );
        assert_eq!(channel_for_client("hespa-tui"), None);
        assert_eq!(channel_for_client("matrix"), None);
    }

    #[test]
    fn status_follows_config_connection_reports_and_failures() {
        let reg = ChannelRegistry::new();
        assert_eq!(reg.snapshot().len(), ChannelKind::ALL.len());
        assert!(
            reg.snapshot()
                .iter()
                .all(|s| s.state == ChannelState::NotConfigured)
        );

        reg.configure(&[
            ConfiguredChannel {
                channel: ChannelKind::Telegram,
                allowed_chats: 2,
                routes: 1,
            },
            ConfiguredChannel {
                channel: ChannelKind::Matrix,
                allowed_chats: 1,
                routes: 0,
            },
        ]);
        assert_eq!(state(&reg, ChannelKind::Telegram), ChannelState::Starting);
        assert_eq!(state(&reg, ChannelKind::Slack), ChannelState::NotConfigured);

        // Legacy bridge: daemon connection alone means connected.
        reg.bridge_connected(ChannelKind::Telegram);
        assert_eq!(state(&reg, ChannelKind::Telegram), ChannelState::Connected);
        reg.bridge_disconnected(ChannelKind::Telegram);
        assert_eq!(state(&reg, ChannelKind::Telegram), ChannelState::Starting);

        // Self-reporting bridge: its report wins over the connection.
        reg.bridge_connected(ChannelKind::Matrix);
        reg.report(ChannelStatusReport {
            channel: ChannelKind::Matrix,
            state: ChannelState::Degraded,
            account: Some("@hespa:example.org".to_owned()),
            detail: Some("sync failed, retrying".to_owned()),
            outbound_pending: 3,
            last_inbound_at: None,
        });
        reg.bridge_connected(ChannelKind::Matrix);
        let matrix = reg
            .snapshot()
            .into_iter()
            .find(|s| s.channel == ChannelKind::Matrix)
            .unwrap_or_else(|| panic!("matrix"));
        assert_eq!(matrix.state, ChannelState::Degraded);
        assert_eq!(matrix.account.as_deref(), Some("@hespa:example.org"));
        assert_eq!(matrix.outbound_pending, 3);
        assert_eq!(matrix.allowed_chats, 1);

        reg.bridge_stopped(ChannelKind::Matrix, Some("M_UNKNOWN_TOKEN".to_owned()));
        assert_eq!(state(&reg, ChannelKind::Matrix), ChannelState::Failed);
        reg.bridge_disconnected(ChannelKind::Matrix);
        assert_eq!(state(&reg, ChannelKind::Matrix), ChannelState::Failed);

        // Dropping a channel from the config.
        reg.configure(&[ConfiguredChannel {
            channel: ChannelKind::Matrix,
            allowed_chats: 1,
            routes: 0,
        }]);
        assert_eq!(
            state(&reg, ChannelKind::Telegram),
            ChannelState::NotConfigured
        );
    }
}
