//! Remote access client state: signed-in Web PWA devices, one-time QR pairing codes,
//! and phone notification status (`Modal::Devices`, `/pair`, `/devices`).

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use hespa_proto::{
    PairingInfo, ReachableUrlSource, RemoteNotifyStatus, WebSessionInfo, WebSessionOrigin,
};

use super::{AppState, Modal};

/// How often the open Devices dialog re-lists devices while a pairing code is shown,
/// so a freshly paired phone appears without a key press.
pub const DEVICES_POLL_INTERVAL: Duration = Duration::from_secs(3);

/// Demo pairing URL (offline demo mode only; reserved example domain).
const DEMO_PAIRING_URL: &str = "http://hespa.example-tailnet.ts.net:7420/?pair=DEMO2345";

/// Selectable action rows inside `Modal::Devices`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicesAction {
    /// `ClientFrame::CreatePairing`.
    Pair,
    /// `ClientFrame::RevokeWebSession { id }` for the selected device.
    Revoke,
    /// `ClientFrame::RevokeWebSession { id: "all" }` (asks for a second press).
    RevokeAll,
    /// `ClientFrame::SendTestNotification`.
    Test,
    /// `ClientFrame::ListWebSessions`.
    Refresh,
}

impl DevicesAction {
    pub const ALL: [Self; 5] = [
        Self::Pair,
        Self::Revoke,
        Self::RevokeAll,
        Self::Test,
        Self::Refresh,
    ];

    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Pair => "p",
            Self::Revoke => "d",
            Self::RevokeAll => "A",
            Self::Test => "t",
            Self::Refresh => "r",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pair => "Pair a device",
            Self::Revoke => "Sign out",
            Self::RevokeAll => "Sign out all",
            Self::Test => "Send test",
            Self::Refresh => "Refresh",
        }
    }
}

/// Short relative time (`now`, `5m ago`, `3h ago`, `2d ago`).
pub fn relative_ago(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - ts).num_seconds().max(0);
    if secs < 60 {
        "now".to_owned()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

/// Remaining lifetime as `m:ss` (`0:00` once expired).
pub fn remaining_mmss(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (expires_at - now).num_seconds().max(0);
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Human-readable origin of a device session.
pub const fn session_origin_label(origin: WebSessionOrigin) -> &'static str {
    match origin {
        WebSessionOrigin::Token => "token link",
        WebSessionOrigin::Pairing => "QR pairing",
    }
}

impl AppState {
    /// Opens the Devices dialog (keeps the current selection in range).
    pub fn open_devices_modal(&mut self) {
        self.modal = Modal::Devices { selected: 0 };
        self.devices_revoke_armed = None;
        self.devices_last_poll = Some(Instant::now());
        self.trigger_modal_scrim();
    }

    /// The pairing code currently shown, if it has not expired yet.
    pub fn active_pairing(&self) -> Option<&PairingInfo> {
        self.pairing.as_ref().filter(|p| p.expires_at > Utc::now())
    }

    /// Public id of the device selected in `Modal::Devices`.
    pub fn selected_web_session(&self) -> Option<&WebSessionInfo> {
        match self.modal {
            Modal::Devices { selected } => self
                .web_sessions
                .get(selected.min(self.web_sessions.len().saturating_sub(1))),
            _ => None,
        }
    }

    /// Applies `ServerFrame::PairingCreated`.
    pub fn apply_pairing_created(&mut self, pairing: PairingInfo) {
        self.status_banner = Some(format!(
            "Pairing code {} — scan the QR code with your phone",
            pairing.display_code()
        ));
        self.pairing_known_sessions = self.web_sessions.iter().map(|s| s.id.clone()).collect();
        self.pairing = Some(pairing);
        self.devices_last_poll = Some(Instant::now());
    }

    /// Applies `ServerFrame::WebSessions`; clears the shown pairing code once a new
    /// device signs in.
    pub fn apply_web_sessions(
        &mut self,
        sessions: Vec<WebSessionInfo>,
        notify: RemoteNotifyStatus,
    ) {
        if self.pairing.is_some() {
            let new_device = sessions
                .iter()
                .find(|s| !self.pairing_known_sessions.contains(&s.id));
            if let Some(device) = new_device {
                self.status_banner = Some(format!("Paired: {}", device.label));
                self.pairing = None;
                self.pairing_known_sessions.clear();
            }
        }
        self.web_sessions = sessions;
        self.remote_notify = Some(notify);
        self.clamp_devices_selection();
    }

    /// Cycles the test notification priority: low → normal → high → urgent.
    pub fn cycle_test_notify_priority(&mut self) {
        use hespa_proto::NotifyPriority as P;
        self.test_notify_priority = match self.test_notify_priority {
            P::Min | P::Urgent => P::Low,
            P::Low => P::Default,
            P::Default => P::High,
            P::High => P::Urgent,
        };
        self.status_banner = Some(format!(
            "Test notification priority: {}",
            self.test_notify_priority.as_str()
        ));
    }

    /// Applies `ServerFrame::TestNotificationSent`.
    pub fn apply_test_notification_sent(&mut self, channels: &[String]) {
        self.status_banner = Some(if channels.is_empty() {
            "No notification channel is configured (enable Web Push on a device or set ntfy_url)"
                .to_owned()
        } else {
            if channels.iter().any(|c| c == "held") {
                "Test notification held until quiet hours end (use priority urgent to bypass)"
                    .to_owned()
            } else {
                format!("Test notification sent via {}", channels.join(", "))
            }
        });
    }

    pub(crate) fn clamp_devices_selection(&mut self) {
        let len = self.web_sessions.len();
        if let Modal::Devices { selected } = &mut self.modal {
            *selected = (*selected).min(len.saturating_sub(1));
        }
    }

    /// Whether the open Devices dialog should re-list devices now (a pairing code is
    /// shown and the last poll is older than [`DEVICES_POLL_INTERVAL`]). Records the poll.
    pub fn devices_poll_due(&mut self, now: Instant) -> bool {
        if self.demo_mode
            || !matches!(self.modal, Modal::Devices { .. })
            || self.active_pairing().is_none()
        {
            return false;
        }
        let due = self
            .devices_last_poll
            .is_none_or(|last| now.duration_since(last) >= DEVICES_POLL_INTERVAL);
        if due {
            self.devices_last_poll = Some(now);
        }
        due
    }

    // -- offline demo ----------------------------------------------------------

    pub(super) fn demo_web_sessions() -> Vec<WebSessionInfo> {
        let now = Utc::now();
        vec![
            WebSessionInfo {
                id: "a1b2c3d4".to_owned(),
                label: "iPhone · Safari".to_owned(),
                origin: WebSessionOrigin::Pairing,
                created_at: now - chrono::Duration::days(3),
                last_seen_at: now - chrono::Duration::minutes(4),
                expires_at: now + chrono::Duration::days(30),
                push_subscriptions: 1,
            },
            WebSessionInfo {
                id: "e5f6a7b8".to_owned(),
                label: "Mac · Firefox".to_owned(),
                origin: WebSessionOrigin::Token,
                created_at: now - chrono::Duration::days(12),
                last_seen_at: now - chrono::Duration::hours(2),
                expires_at: now + chrono::Duration::days(28),
                push_subscriptions: 0,
            },
        ]
    }

    pub(super) fn demo_remote_notify() -> RemoteNotifyStatus {
        RemoteNotifyStatus {
            web_push: true,
            push_subscriptions: 1,
            ntfy: false,
            quiet_hours: Some("22:00-07:00".to_owned()),
            quiet_now: false,
            base_url: Some("http://hespa.example-tailnet.ts.net:7420".to_owned()),
            timezone: Some("Europe/Berlin".to_owned()),
            quiet_hours_mode: hespa_proto::QuietHoursMode::Hold,
            urgent_bypasses_quiet_hours: true,
            quiet_hours_bypass: vec![hespa_proto::NotifyKind::Permission],
            held: 0,
            priorities: hespa_proto::NotifyKind::ALL
                .iter()
                .map(|k| (*k, k.default_priority()))
                .collect(),
            escalation: hespa_proto::EscalationConfig::default(),
            escalating: 1,
        }
    }

    /// Demo-mode pairing code with a real, scannable QR code for an example URL.
    pub fn demo_pairing() -> PairingInfo {
        PairingInfo {
            code: "DEMO2345".to_owned(),
            url: DEMO_PAIRING_URL.to_owned(),
            base_url: "http://hespa.example-tailnet.ts.net:7420".to_owned(),
            source: ReachableUrlSource::Tailscale,
            expires_at: Utc::now() + chrono::Duration::minutes(5),
            qr: crate::qr::qr_rows(DEMO_PAIRING_URL),
            warnings: Vec::new(),
        }
    }

    /// Runs a Devices action locally in demo mode.
    pub fn apply_demo_devices_action(&mut self, action: DevicesAction) {
        match action {
            DevicesAction::Pair => self.apply_pairing_created(Self::demo_pairing()),
            DevicesAction::Revoke => {
                if let Some(id) = self.selected_web_session().map(|s| s.id.clone()) {
                    let label = self
                        .web_sessions
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| s.label.clone())
                        .unwrap_or_default();
                    self.web_sessions.retain(|s| s.id != id);
                    self.status_banner = Some(format!("Demo: signed out {label}"));
                } else {
                    self.status_banner = Some("No device selected".to_owned());
                }
            }
            DevicesAction::RevokeAll => {
                self.web_sessions.clear();
                self.status_banner = Some("Demo: signed out every device".to_owned());
            }
            DevicesAction::Test => {
                self.apply_test_notification_sent(&["desktop".to_owned(), "web_push:1".to_owned()]);
                if let Some(msg) = self.status_banner.take() {
                    self.status_banner =
                        Some(format!("{msg} ({})", self.test_notify_priority.as_str()));
                }
            }
            DevicesAction::Refresh => {
                self.status_banner = Some("Demo: device list refreshed".to_owned());
            }
        }
        self.clamp_devices_selection();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_and_countdown() {
        let now = Utc::now();
        assert_eq!(relative_ago(now, now), "now");
        assert_eq!(
            relative_ago(now - chrono::Duration::minutes(5), now),
            "5m ago"
        );
        assert_eq!(
            relative_ago(now - chrono::Duration::hours(3), now),
            "3h ago"
        );
        assert_eq!(relative_ago(now - chrono::Duration::days(2), now), "2d ago");
        assert_eq!(
            remaining_mmss(now + chrono::Duration::seconds(125), now),
            "2:05"
        );
        assert_eq!(
            remaining_mmss(now - chrono::Duration::seconds(5), now),
            "0:00"
        );
    }
}
