//! Hub client state (`Modal::Hub`, `/hub`): `@bot@host` requests and their replies,
//! registered peers with their unread Inbox items, channel bridge claims and peer
//! tokens. Composer messages that start with `@bot@host` go through the hub.

use chrono::{Duration, Utc};
use hespa_proto::{
    BridgeClaim, BridgeState, ChannelKind, DeliveryTarget, HubHostStatus, HubInboxItem,
    HubOverview, HubRequest, HubRequestStatus, HubTarget, PeerScope, PeerTokenInfo, PostfachItem,
};
use uuid::Uuid;

use super::{AppState, Modal};

/// Sub-view inside `Modal::Hub`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubModalMode {
    Browse,
    /// `s`: send `text` to `target` (`bot@host`); Tab switches fields.
    Send {
        target: String,
        text: String,
        field: usize,
    },
    /// `n`: new peer token; Tab toggles the `message` scope (`read` is always on).
    NewToken {
        name: String,
        message: bool,
    },
    /// The secret of a token that was just created (shown once).
    Secret {
        name: String,
        secret: String,
    },
}

/// A selectable row of the Browse view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HubRow {
    Request(usize),
    Token(usize),
}

/// One-glyph status of a request.
pub const fn request_glyph(status: HubRequestStatus) -> &'static str {
    match status {
        HubRequestStatus::Queued => "…",
        HubRequestStatus::Running => "▸",
        HubRequestStatus::Done => "✓",
        HubRequestStatus::Failed => "✗",
    }
}

/// `"telegram 1a2b3c4d running"` / `"… standby (mini runs it)"`.
pub fn bridge_label(claim: &BridgeClaim) -> String {
    let fp: String = claim.fingerprint.chars().take(8).collect();
    match (claim.state, claim.owner.as_deref()) {
        (BridgeState::Standby, Some(owner)) => format!(
            "{} {fp} on {}: standby ({owner} runs it)",
            claim.channel.as_str(),
            claim.host
        ),
        (BridgeState::Standby, None) => {
            format!("{} {fp} on {}: standby", claim.channel.as_str(), claim.host)
        }
        (BridgeState::Running, _) => {
            format!("{} {fp} on {}: running", claim.channel.as_str(), claim.host)
        }
    }
}

impl AppState {
    /// Opens the Hub dialog.
    pub fn open_hub_modal(&mut self) {
        self.modal = Modal::Hub {
            selected: 0,
            mode: HubModalMode::Browse,
        };
        self.hub_revoke_armed = None;
        self.trigger_modal_scrim();
    }

    /// Selectable rows: requests first, then peer tokens.
    pub fn hub_rows(&self) -> Vec<HubRow> {
        let Some(hub) = self.hub.as_ref() else {
            return Vec::new();
        };
        (0..hub.requests.len())
            .map(HubRow::Request)
            .chain((0..hub.tokens.len()).map(HubRow::Token))
            .collect()
    }

    pub fn selected_hub_row(&self) -> Option<HubRow> {
        match self.modal {
            Modal::Hub { selected, .. } => {
                let rows = self.hub_rows();
                rows.get(selected.min(rows.len().saturating_sub(1)))
                    .copied()
            }
            _ => None,
        }
    }

    pub fn selected_hub_request(&self) -> Option<&HubRequest> {
        match self.selected_hub_row()? {
            HubRow::Request(i) => self.hub.as_ref()?.requests.get(i),
            HubRow::Token(_) => None,
        }
    }

    pub fn selected_peer_token(&self) -> Option<&PeerTokenInfo> {
        match self.selected_hub_row()? {
            HubRow::Token(i) => self.hub.as_ref()?.tokens.get(i),
            HubRow::Request(_) => None,
        }
    }

    pub(crate) fn clamp_hub_selection(&mut self) {
        let len = self.hub_rows().len();
        if let Modal::Hub { selected, .. } = &mut self.modal {
            *selected = (*selected).min(len.saturating_sub(1));
        }
    }

    /// Whether `host` is a registered peer (composer `@bot@host` routing).
    pub fn is_known_hub_host(&self, host: &str) -> bool {
        self.hosts.iter().any(|h| {
            h.name.eq_ignore_ascii_case(host)
                || h.tailscale_name
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(host))
        }) || self
            .hub
            .as_ref()
            .is_some_and(|hub| hub.hosts.iter().any(|h| h.name.eq_ignore_ascii_case(host)))
    }

    /// Splits a composer message `@bot@host text` addressed to a registered peer.
    pub fn hub_address(&self, text: &str) -> Option<(HubTarget, String)> {
        let trimmed = text.trim_start();
        if !trimmed.starts_with('@') {
            return None;
        }
        let split = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        let target = HubTarget::parse(&trimmed[..split])?;
        if !self.is_known_hub_host(&target.host) {
            return None;
        }
        let body = trimmed[split..].trim();
        (!body.is_empty()).then(|| (target, body.to_owned()))
    }

    /// Applies `ServerFrame::HubOverview`.
    pub fn apply_hub_overview(&mut self, overview: HubOverview) {
        self.hub = Some(overview);
        self.clamp_hub_selection();
    }

    /// Applies `ServerFrame::HubRequestUpdated` (newest first; a banner when it finishes).
    pub fn apply_hub_request(&mut self, request: HubRequest) {
        let hub = self.hub.get_or_insert_with(HubOverview::default);
        let previous = hub
            .requests
            .iter()
            .position(|r| r.correlation_id == request.correlation_id)
            .map(|i| hub.requests.remove(i));
        let finished_now =
            request.status.is_final() && previous.as_ref().is_none_or(|p| !p.status.is_final());
        if finished_now {
            self.status_banner = Some(match request.status {
                HubRequestStatus::Done => format!("@{} replied (open /hub)", request.target()),
                _ => format!(
                    "@{} failed: {}",
                    request.target(),
                    request.error.as_deref().unwrap_or("unknown error")
                ),
            });
        } else if previous.is_none() {
            self.status_banner = Some(format!(
                "Sent to @{}; the reply arrives here and in /hub",
                request.target()
            ));
        }
        hub.requests.insert(0, request);
        self.clamp_hub_selection();
    }

    /// Applies `ServerFrame::PeerTokens`.
    pub fn apply_peer_tokens(&mut self, tokens: Vec<PeerTokenInfo>) {
        self.hub.get_or_insert_with(HubOverview::default).tokens = tokens;
        self.clamp_hub_selection();
    }

    /// Applies `ServerFrame::PeerTokenCreated`: shows the secret once.
    pub fn apply_peer_token_created(&mut self, token: PeerTokenInfo, secret: String) {
        let name = token.name.clone();
        let hub = self.hub.get_or_insert_with(HubOverview::default);
        hub.tokens.retain(|t| t.id != token.id);
        hub.tokens.insert(0, token);
        if let Modal::Hub { mode, .. } = &mut self.modal {
            *mode = HubModalMode::Secret { name, secret };
        } else {
            self.status_banner = Some(format!("Peer token for {name} created (open /hub)"));
        }
    }

    // -- offline demo ----------------------------------------------------------

    pub(super) fn demo_hub_overview(host_name: &str) -> HubOverview {
        let now = Utc::now();
        let request =
            |bot: &str, host: &str, text: &str, status, reply: Option<&str>, mins| HubRequest {
                correlation_id: Uuid::new_v4(),
                host: host.to_owned(),
                bot: bot.to_owned(),
                text: text.to_owned(),
                origin: Some(DeliveryTarget::channel(ChannelKind::Telegram, "100200300")),
                status,
                reply: reply.map(str::to_owned),
                error: None,
                delivered: status == HubRequestStatus::Done,
                created_at: now - Duration::minutes(mins),
                updated_at: now - Duration::minutes(mins / 2),
            };
        HubOverview {
            host_name: host_name.to_owned(),
            hosts: vec![
                HubHostStatus {
                    name: "mac-mini".to_owned(),
                    connected: true,
                    error: None,
                    bots: vec!["coder".to_owned(), "ops".to_owned()],
                    inbox_unread: 1,
                },
                HubHostStatus {
                    name: "build-box".to_owned(),
                    connected: false,
                    error: Some("timed out connecting to peer".to_owned()),
                    bots: Vec::new(),
                    inbox_unread: 0,
                },
            ],
            requests: vec![
                request(
                    "coder",
                    "mac-mini",
                    "Run the benchmark suite on main",
                    HubRequestStatus::Running,
                    None,
                    3,
                ),
                request(
                    "ops",
                    "mac-mini",
                    "Is the nightly backup green?",
                    HubRequestStatus::Done,
                    Some("Yes: last night's backup finished at 02:14 (4.2 GB, verified)."),
                    42,
                ),
            ],
            inbox: vec![HubInboxItem {
                host: "mac-mini".to_owned(),
                item: PostfachItem {
                    id: Uuid::new_v4(),
                    bot_id: Uuid::new_v4(),
                    session_id: None,
                    title: "Routine: dependency audit".to_owned(),
                    summary: "2 advisories, both in dev dependencies".to_owned(),
                    read: false,
                    created_at: now - Duration::hours(2),
                    untrusted: false,
                },
            }],
            bridges: vec![
                BridgeClaim {
                    channel: ChannelKind::Telegram,
                    fingerprint: "3f9a1c0d7e2b4a61".to_owned(),
                    host: "mac-mini".to_owned(),
                    state: BridgeState::Running,
                    owner: None,
                    since: now - Duration::days(1),
                },
                BridgeClaim {
                    channel: ChannelKind::Telegram,
                    fingerprint: "3f9a1c0d7e2b4a61".to_owned(),
                    host: host_name.to_owned(),
                    state: BridgeState::Standby,
                    owner: Some("mac-mini".to_owned()),
                    since: now - Duration::hours(5),
                },
            ],
            tokens: vec![PeerTokenInfo {
                id: "c0ffee01".to_owned(),
                name: "mac-mini".to_owned(),
                scopes: vec![PeerScope::Read, PeerScope::Message],
                created_at: now - Duration::days(9),
                last_used_at: Some(now - Duration::minutes(1)),
            }],
        }
    }

    /// Demo-mode `@bot@host` send: queued locally, answered by a canned reply.
    pub fn apply_demo_hub_send(&mut self, target: &HubTarget, text: &str) {
        let now = Utc::now();
        let request = HubRequest {
            correlation_id: Uuid::new_v4(),
            host: target.host.clone(),
            bot: target.bot.clone(),
            text: text.to_owned(),
            origin: None,
            status: HubRequestStatus::Done,
            reply: Some(format!(
                "Demo reply from {} on {}: done.",
                target.bot, target.host
            )),
            error: None,
            delivered: true,
            created_at: now,
            updated_at: now,
        };
        self.apply_hub_request(request);
    }

    /// Demo-mode cancellation of an open request.
    pub fn apply_demo_hub_cancel(&mut self, correlation_id: Uuid) {
        let Some(mut request) = self
            .hub
            .as_ref()
            .and_then(|hub| {
                hub.requests
                    .iter()
                    .find(|r| r.correlation_id == correlation_id)
            })
            .cloned()
        else {
            return;
        };
        request.status = HubRequestStatus::Failed;
        request.error = Some("cancelled".to_owned());
        request.delivered = true;
        request.updated_at = Utc::now();
        self.apply_hub_request(request);
    }

    /// Demo-mode token creation.
    pub fn apply_demo_peer_token(&mut self, name: &str, scopes: Vec<PeerScope>) {
        let now = Utc::now();
        let id = format!("{:08x}", now.timestamp_subsec_nanos());
        self.apply_peer_token_created(
            PeerTokenInfo {
                id,
                name: name.to_owned(),
                scopes,
                created_at: now,
                last_used_at: None,
            },
            "hpt1.demo-secret-shown-once".to_owned(),
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn composer_routes_only_registered_hosts() {
        let mut state = AppState::new(
            crate::theme::Theme::neutral(),
            false,
            std::path::PathBuf::from("/tmp/bots"),
        );
        state.hub = Some(AppState::demo_hub_overview("laptop"));
        let (target, body) = state.hub_address("@coder@mac-mini  run it ").unwrap();
        assert_eq!(target.to_string(), "coder@mac-mini");
        assert_eq!(body, "run it");
        assert!(state.hub_address("@coder@unknown run it").is_none());
        assert!(state.hub_address("@coder@mac-mini").is_none(), "empty body");
        assert!(state.hub_address("mail me@mac-mini").is_none());
        assert!(state.hub_address("@coder hi").is_none());
    }

    #[test]
    fn request_updates_upsert_and_announce_replies() {
        let mut state = AppState::new(
            crate::theme::Theme::neutral(),
            false,
            std::path::PathBuf::from("/tmp/bots"),
        );
        state.hub = Some(AppState::demo_hub_overview("laptop"));
        let mut running = state.hub.as_ref().unwrap().requests[0].clone();
        running.status = HubRequestStatus::Done;
        running.reply = Some("ok".to_owned());
        state.apply_hub_request(running.clone());
        let hub = state.hub.as_ref().unwrap();
        assert_eq!(hub.requests.len(), 2);
        assert_eq!(hub.requests[0].reply.as_deref(), Some("ok"));
        assert!(state.status_banner.as_deref().unwrap().contains("replied"));

        // Unchanged final state: no new banner.
        state.status_banner = None;
        state.apply_hub_request(running);
        assert!(state.status_banner.is_none());
    }

    #[test]
    fn demo_cancel_fails_the_open_request() {
        let mut state = AppState::new(
            crate::theme::Theme::neutral(),
            false,
            std::path::PathBuf::from("/tmp/bots"),
        );
        state.hub = Some(AppState::demo_hub_overview("laptop"));
        let open = state
            .hub
            .as_ref()
            .unwrap()
            .requests
            .iter()
            .find(|r| !r.status.is_final())
            .unwrap()
            .correlation_id;
        state.apply_demo_hub_cancel(open);
        let req = state
            .hub
            .as_ref()
            .unwrap()
            .requests
            .iter()
            .find(|r| r.correlation_id == open)
            .unwrap();
        assert_eq!(req.status, HubRequestStatus::Failed);
        assert_eq!(req.error.as_deref(), Some("cancelled"));
    }

    #[test]
    fn bridge_labels_name_the_owner() {
        let hub = AppState::demo_hub_overview("laptop");
        assert_eq!(
            bridge_label(&hub.bridges[1]),
            "telegram 3f9a1c0d on laptop: standby (mac-mini runs it)"
        );
        assert!(bridge_label(&hub.bridges[0]).ends_with("running"));
    }

    #[test]
    fn rows_cover_requests_then_tokens() {
        let mut state = AppState::new(
            crate::theme::Theme::neutral(),
            false,
            std::path::PathBuf::from("/tmp/bots"),
        );
        state.hub = Some(AppState::demo_hub_overview("laptop"));
        state.open_hub_modal();
        assert_eq!(
            state.hub_rows(),
            vec![HubRow::Request(0), HubRow::Request(1), HubRow::Token(0)]
        );
        if let Modal::Hub { selected, .. } = &mut state.modal {
            *selected = 2;
        }
        assert_eq!(state.selected_peer_token().unwrap().id, "c0ffee01");
        assert!(state.selected_hub_request().is_none());
    }
}
