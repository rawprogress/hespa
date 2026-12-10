//! Channel bridge status view (`Modal::Channels`, `/channels`): Telegram, Discord, Slack,
//! Matrix, Signal and Email with their live state as reported by the daemon.

use chrono::Utc;
use hespa_proto::{ChannelKind, ChannelState, ChannelStatus};

use super::{AppState, Modal};

impl AppState {
    /// Opens the Channels dialog.
    pub fn open_channels_modal(&mut self) {
        self.modal = Modal::Channels { selected: 0 };
        self.trigger_modal_scrim();
    }

    /// Applies `ServerFrame::ChannelStatuses` (reply to `list_channels` and live pushes).
    pub fn apply_channel_statuses(&mut self, mut channels: Vec<ChannelStatus>) {
        channels.sort_by_key(|s| {
            ChannelKind::ALL
                .iter()
                .position(|c| *c == s.channel)
                .unwrap_or(usize::MAX)
        });
        self.channel_statuses = channels;
        self.channel_statuses_loaded = true;
        self.clamp_channels_selection();
    }

    /// The channel selected in `Modal::Channels`.
    pub fn selected_channel_status(&self) -> Option<&ChannelStatus> {
        match self.modal {
            Modal::Channels { selected } => self
                .channel_statuses
                .get(selected.min(self.channel_statuses.len().saturating_sub(1))),
            _ => None,
        }
    }

    pub(crate) fn clamp_channels_selection(&mut self) {
        let len = self.channel_statuses.len();
        if let Modal::Channels { selected } = &mut self.modal {
            *selected = (*selected).min(len.saturating_sub(1));
        }
    }

    // -- offline demo ----------------------------------------------------------

    /// Demo channel statuses: one channel per state, realistic but fictional accounts.
    pub(super) fn demo_channel_statuses() -> Vec<ChannelStatus> {
        let now = Utc::now();
        let status = |channel: ChannelKind, state: ChannelState| ChannelStatus::new(channel, state);
        vec![
            ChannelStatus {
                account: Some("@hespa_demo_bot".to_owned()),
                allowed_chats: 2,
                routes: 1,
                last_inbound_at: Some(now - chrono::Duration::minutes(6)),
                ..status(ChannelKind::Telegram, ChannelState::Connected)
            },
            ChannelStatus {
                account: Some("Hespa#4821".to_owned()),
                allowed_chats: 3,
                routes: 0,
                last_inbound_at: Some(now - chrono::Duration::hours(5)),
                ..status(ChannelKind::Discord, ChannelState::Connected)
            },
            ChannelStatus {
                detail: Some("Socket Mode reconnecting".to_owned()),
                allowed_chats: 1,
                ..status(ChannelKind::Slack, ChannelState::Starting)
            },
            ChannelStatus {
                account: Some("@hespa:matrix.example.org".to_owned()),
                detail: Some("sync failed (HTTP 502), retrying in 30s".to_owned()),
                allowed_chats: 2,
                routes: 1,
                outbound_pending: 3,
                last_inbound_at: Some(now - chrono::Duration::days(1)),
                ..status(ChannelKind::Matrix, ChannelState::Degraded)
            },
            ChannelStatus {
                account: Some("+15550100".to_owned()),
                detail: Some(
                    "signal-cli not found on PATH; install it or set [signal] http_url".to_owned(),
                ),
                allowed_chats: 1,
                ..status(ChannelKind::Signal, ChannelState::Failed)
            },
            status(ChannelKind::Email, ChannelState::NotConfigured),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::theme::Theme;

    #[test]
    fn statuses_are_sorted_and_selection_is_clamped() {
        let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
        assert!(!state.channel_statuses_loaded);
        state.modal = Modal::Channels { selected: 9 };
        state.apply_channel_statuses(vec![
            ChannelStatus::new(ChannelKind::Email, ChannelState::Connected),
            ChannelStatus::new(ChannelKind::Telegram, ChannelState::Failed),
        ]);
        assert!(state.channel_statuses_loaded);
        assert_eq!(state.channel_statuses[0].channel, ChannelKind::Telegram);
        assert_eq!(state.modal, Modal::Channels { selected: 1 });
        assert_eq!(
            state.selected_channel_status().map(|s| s.channel),
            Some(ChannelKind::Email)
        );
    }

    #[test]
    fn demo_covers_every_channel_and_state() {
        let demo = AppState::demo_channel_statuses();
        assert_eq!(demo.len(), ChannelKind::ALL.len());
        for state in [
            ChannelState::Connected,
            ChannelState::Starting,
            ChannelState::Degraded,
            ChannelState::Failed,
            ChannelState::NotConfigured,
        ] {
            assert!(demo.iter().any(|s| s.state == state), "{state:?}");
        }
    }
}
