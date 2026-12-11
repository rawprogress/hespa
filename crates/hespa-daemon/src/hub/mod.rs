//! Hub: `@bot@host` routing between Hespa daemons, peer tokens with restricted trust,
//! and channel bridge ownership (one host per bot token).
//!
//! - **Hub side** (`hub_send`): the request is stored in `hub_requests`, submitted to the
//!   peer (`hub_submit`) and polled (`hub_poll`) until the peer reports the reply; the
//!   reply is routed back by correlation id to its origin (a channel chat via
//!   `ChannelDelivery`, ntfy, or a notification for the Inbox).
//! - **Peer side** (`hub_submit`): the message is queued on the bot's Main session with
//!   the correlation id as its delivery id; the turn's reply is kept in `hub_inbound`,
//!   visible only to the peer token that submitted it.
//! - **Peer tokens** (`hpt1.…`, [`peer_tokens`]) authenticate peers with [`PeerScope`]s;
//!   [`peer_requirement`] is the default-deny allowlist enforced on every frame.
//! - **Trust:** a peer token stands for one of the operator's own hosts. Messages it
//!   submits are trusted operator input: they run on the bot's Main session with the
//!   bot's permission mode and are never tainted (see SECURITY.md, "Scoped peer tokens").
//!   Only trusted input is forwarded through the hub in the first place.
//! - **Bridge ownership** ([`bridges`]): bridges claim their bot token by fingerprint and
//!   stand by while a peer runs the same token.

pub mod bridges;
pub mod peer_tokens;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hespa_proto::{ClientFrame, PeerScope};
use uuid::Uuid;

use self::bridges::LocalBridges;
use self::peer_tokens::{PeerGrant, PeerTokenStore};

/// How often open `@bot@host` requests are polled on their peers.
pub const POLL_INTERVAL_SECS: u64 = 3;

/// Longest message accepted from a peer (bytes).
pub const MAX_HUB_TEXT_BYTES: usize = 64 * 1024;

/// What a frame needs on a peer-token connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRequirement {
    /// Handshake and keep-alive.
    Always,
    Scope(PeerScope),
    /// Not available to peers: shell, permission and question answers, configuration,
    /// bot management and everything else not listed.
    Never,
}

/// The default-deny allowlist for peer-token connections.
pub fn peer_requirement(frame: &ClientFrame) -> PeerRequirement {
    match frame {
        ClientFrame::Hello { .. } | ClientFrame::Ping => PeerRequirement::Always,
        ClientFrame::ListBots
        | ClientFrame::ListSessions { .. }
        | ClientFrame::Subscribe { .. }
        | ClientFrame::LoadOlderEvents { .. }
        | ClientFrame::LoadNewerEvents { .. }
        | ClientFrame::LoadEventsAround { .. }
        | ClientFrame::Unsubscribe { .. }
        | ClientFrame::ListNeedsYou { .. }
        | ClientFrame::ListPostfach { .. }
        | ClientFrame::ListBridgeClaims => PeerRequirement::Scope(PeerScope::Read),
        ClientFrame::SendMessage { .. }
        | ClientFrame::HubSubmit { .. }
        | ClientFrame::HubPoll { .. } => PeerRequirement::Scope(PeerScope::Message),
        _ => PeerRequirement::Never,
    }
}

/// Checks a frame from a peer connection; `Err` carries the message sent back.
pub fn check_peer_frame(grant: &PeerGrant, frame: &ClientFrame) -> Result<(), String> {
    match peer_requirement(frame) {
        PeerRequirement::Always => Ok(()),
        PeerRequirement::Scope(scope) if grant.allows(scope) => Ok(()),
        PeerRequirement::Scope(scope) => Err(format!(
            "peer token `{}` lacks the `{scope}` scope",
            grant.name
        )),
        PeerRequirement::Never => Err(format!(
            "not available to peer tokens (peer `{}`): shell, permission answers and \
             configuration need the owner's own credentials",
            grant.name
        )),
    }
}

/// In-memory hub state owned by the `SessionManager`.
#[derive(Debug)]
pub struct HubState {
    pub tokens: PeerTokenStore,
    /// Delivery ids (= correlation ids) of queued `hub_submit` messages.
    pub(crate) inbound_deliveries: Mutex<HashSet<Uuid>>,
    /// Session id → correlation id of the running `hub_submit` turn.
    pub(crate) active_turns: Mutex<HashMap<Uuid, Uuid>>,
    pub bridges: LocalBridges,
    /// Serializes outbound poll rounds (and cancellations, so a reply in flight does not
    /// overwrite a cancelled request).
    pub(crate) poll_lock: tokio::sync::Mutex<()>,
    /// `[hub] offline_timeout_secs` (`0` = wait for the peer indefinitely).
    offline_timeout_secs: AtomicU64,
    /// Peer name → when polling it first failed (cleared on the next successful poll).
    unreachable_since: Mutex<HashMap<String, Instant>>,
}

impl HubState {
    pub fn open(data_dir: &Path) -> Self {
        Self {
            tokens: PeerTokenStore::open(&data_dir.join("remote").join("peer_tokens.json")),
            inbound_deliveries: Mutex::new(HashSet::new()),
            active_turns: Mutex::new(HashMap::new()),
            bridges: LocalBridges::default(),
            poll_lock: tokio::sync::Mutex::new(()),
            offline_timeout_secs: AtomicU64::new(hespa_proto::DEFAULT_HUB_OFFLINE_TIMEOUT_SECS),
            unreachable_since: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_offline_timeout_secs(&self, secs: u64) {
        self.offline_timeout_secs.store(secs, Ordering::Relaxed);
    }

    /// Records a failed poll of `host` at `now`. Returns how long the peer has been
    /// unreachable once that exceeds the offline timeout (`None` while it may still come
    /// back, or when the timeout is off).
    pub(crate) fn peer_unreachable(&self, host: &str, now: Instant) -> Option<Duration> {
        let since = *self
            .unreachable_since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(host.to_ascii_lowercase())
            .or_insert(now);
        let timeout = self.offline_timeout_secs.load(Ordering::Relaxed);
        let offline = now.saturating_duration_since(since);
        (timeout > 0 && offline >= Duration::from_secs(timeout)).then_some(offline)
    }

    /// The peer answered a poll: its offline clock restarts.
    pub(crate) fn peer_reachable(&self, host: &str) {
        self.unreachable_since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&host.to_ascii_lowercase());
    }

    pub(crate) fn lock_inbound(&self) -> std::sync::MutexGuard<'_, HashSet<Uuid>> {
        self.inbound_deliveries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn lock_active(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Uuid>> {
        self.active_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The first line of a message a peer submitted, so the transcript shows where it came from.
pub fn inbound_text(from_host: &str, text: &str) -> String {
    let from = from_host.trim();
    let from = if from.is_empty() { "a peer" } else { from };
    format!("[via hub from {from}]\n{}", text.trim())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use hespa_proto::{InboxMode, NeedsYouAction};

    fn grant(scopes: &[PeerScope]) -> PeerGrant {
        PeerGrant {
            token_id: "t1".to_owned(),
            name: "mini".to_owned(),
            scopes: scopes.to_vec(),
        }
    }

    #[test]
    fn peers_never_reach_shell_permissions_or_config() {
        let full = grant(&PeerScope::ALL);
        let session_id = Uuid::new_v4();
        for frame in [
            ClientFrame::RespondPermission {
                session_id,
                request_id: "r".to_owned(),
                behavior: hespa_proto::PermissionBehavior::AllowAlways,
            },
            ClientFrame::NeedsYouAct {
                item_id: "perm:1".to_owned(),
                host: None,
                action: NeedsYouAction::Allow,
            },
            ClientFrame::DeleteBot {
                bot_id: Uuid::new_v4(),
            },
            ClientFrame::CreatePeerToken {
                name: "x".to_owned(),
                scopes: vec![PeerScope::Read],
            },
            ClientFrame::SetAutoConfirm {
                memory: true,
                evolution: true,
            },
            ClientFrame::HubSend {
                target: "a@b".to_owned(),
                text: "relay".to_owned(),
                origin: None,
            },
        ] {
            assert_eq!(
                peer_requirement(&frame),
                PeerRequirement::Never,
                "{frame:?}"
            );
            assert!(check_peer_frame(&full, &frame).is_err());
        }
    }

    #[test]
    fn scopes_gate_reading_and_messaging() {
        let read_only = grant(&[PeerScope::Read]);
        let message_only = grant(&[PeerScope::Message]);
        let send = ClientFrame::SendMessage {
            session_id: Uuid::new_v4(),
            delivery_id: Uuid::new_v4(),
            text: "hi".to_owned(),
            mode: InboxMode::Queue,
            attachments: Vec::new(),
            untrusted: false,
            origin: None,
        };
        assert!(check_peer_frame(&read_only, &ClientFrame::ListBots).is_ok());
        assert!(check_peer_frame(&read_only, &send).is_err());
        assert!(check_peer_frame(&message_only, &send).is_ok());
        assert!(check_peer_frame(&message_only, &ClientFrame::ListBots).is_err());
        assert!(check_peer_frame(&message_only, &ClientFrame::Ping).is_ok());
    }

    #[test]
    fn inbound_text_names_the_sender() {
        assert_eq!(inbound_text("laptop", " hi "), "[via hub from laptop]\nhi");
        assert_eq!(inbound_text(" ", "hi"), "[via hub from a peer]\nhi");
    }
}
