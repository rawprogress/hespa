//! Channel bridge ownership: only one host runs a given bot token.
//!
//! Telegram answers concurrent `getUpdates` long polls for one bot token with
//! `409 Conflict`, and two hosts answering the same Discord or Slack bot would reply
//! twice. Each bridge therefore claims its token by fingerprint (a truncated SHA-256;
//! the token never leaves the host) and asks the registered peers before it starts:
//!
//! - a bridge that is not running stands by while any reachable peer runs the token,
//!   and takes over once no reachable peer does;
//! - two running bridges (both started while unreachable for each other) resolve the
//!   conflict deterministically: the host whose name sorts later yields.
//!
//! Without registered peers nothing is queried and bridges start immediately.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hespa_proto::{BridgeClaim, BridgeState, ChannelKind};
use tokio::sync::watch;
use tracing::{info, warn};

use crate::manager::SessionManager;

/// How often a bridge re-checks its peers' claims.
pub const CLAIM_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// Fingerprint of a bridge's bot token: 16 hex chars of SHA-256 over channel and token.
pub fn token_fingerprint(channel: ChannelKind, token: &str) -> String {
    let digest = crate::hooks::sha256_hex(
        format!("hespa-bridge:{}:{}", channel.as_str(), token.trim()).as_bytes(),
    );
    digest.chars().take(16).collect()
}

/// Decides who should run a bridge. `peers` are claims of reachable peers for the same
/// fingerprint. Returns the peer to stand by for, or `None` to run locally.
pub fn yield_to(local_host: &str, running_locally: bool, peers: &[BridgeClaim]) -> Option<String> {
    let mut running: Vec<&str> = peers
        .iter()
        .filter(|c| c.state == BridgeState::Running)
        .map(|c| c.host.as_str())
        .filter(|host| !host.eq_ignore_ascii_case(local_host))
        .collect();
    running.sort_by_key(|h| h.to_ascii_lowercase());
    let first = running.first().copied()?;
    if !running_locally {
        return Some(first.to_owned());
    }
    // Both run it: the host whose name sorts first keeps it.
    (first.to_ascii_lowercase() < local_host.to_ascii_lowercase()).then(|| first.to_owned())
}

#[derive(Debug, Clone)]
struct LocalBridge {
    channel: ChannelKind,
    fingerprint: String,
    state: BridgeState,
    owner: Option<String>,
    since: DateTime<Utc>,
}

/// Bridges of this host and their claim state.
#[derive(Debug, Default)]
pub struct LocalBridges {
    inner: Mutex<Vec<LocalBridge>>,
}

impl LocalBridges {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<LocalBridge>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records the state of the bridge for `fingerprint`.
    pub fn set(
        &self,
        channel: ChannelKind,
        fingerprint: &str,
        state: BridgeState,
        owner: Option<String>,
    ) {
        let mut bridges = self.lock();
        let now = Utc::now();
        match bridges.iter_mut().find(|b| b.fingerprint == fingerprint) {
            Some(b) => {
                if b.state != state || b.owner != owner {
                    b.since = now;
                }
                b.channel = channel;
                b.state = state;
                b.owner = owner;
            }
            None => bridges.push(LocalBridge {
                channel,
                fingerprint: fingerprint.to_owned(),
                state,
                owner,
                since: now,
            }),
        }
    }

    /// Forgets a bridge that stopped.
    pub fn remove(&self, fingerprint: &str) {
        self.lock().retain(|b| b.fingerprint != fingerprint);
    }

    /// Claims as reported to peers and shown in the hub view.
    pub fn claims(&self, host: &str) -> Vec<BridgeClaim> {
        self.lock()
            .iter()
            .map(|b| BridgeClaim {
                channel: b.channel,
                fingerprint: b.fingerprint.clone(),
                host: host.to_owned(),
                state: b.state,
                owner: b.owner.clone(),
                since: b.since,
            })
            .collect()
    }
}

/// Runs a channel bridge while this host owns its bot token. `run` starts the bridge
/// and must stop when the watch value turns `true`; it is called again after a
/// standby. `token` is the bot token (`None`: no ownership check).
pub async fn run_owned<F, Fut, E>(
    manager: Arc<SessionManager>,
    channel: ChannelKind,
    token: Option<String>,
    mut run: F,
) -> Result<(), E>
where
    F: FnMut(watch::Receiver<bool>) -> Fut,
    Fut: Future<Output = Result<(), E>>,
{
    let Some(fingerprint) = token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(|t| token_fingerprint(channel, t))
    else {
        let (_tx, rx) = watch::channel(false);
        return run(rx).await;
    };
    let bridges = &manager.hub().bridges;
    loop {
        // Stand by while a reachable peer runs the same token.
        while let Some(owner) = manager.bridge_owner_elsewhere(&fingerprint, false).await {
            if bridges_state(&manager, &fingerprint) != Some(BridgeState::Standby) {
                info!(channel = channel.as_str(), %owner, "bridge bot token runs on a peer; standing by");
            }
            bridges.set(channel, &fingerprint, BridgeState::Standby, Some(owner));
            tokio::time::sleep(CLAIM_CHECK_INTERVAL).await;
        }
        bridges.set(channel, &fingerprint, BridgeState::Running, None);
        let (stop_tx, stop_rx) = watch::channel(false);
        let bridge = run(stop_rx);
        tokio::pin!(bridge);
        let watcher = async {
            loop {
                tokio::time::sleep(CLAIM_CHECK_INTERVAL).await;
                if let Some(owner) = manager.bridge_owner_elsewhere(&fingerprint, true).await {
                    return owner;
                }
            }
        };
        tokio::select! {
            res = &mut bridge => {
                bridges.remove(&fingerprint);
                return res;
            }
            owner = watcher => {
                warn!(channel = channel.as_str(), %owner, "peer runs the same bot token; this host yields");
                let _ = stop_tx.send(true);
                if let Err(err) = bridge.await {
                    bridges.remove(&fingerprint);
                    return Err(err);
                }
                bridges.set(channel, &fingerprint, BridgeState::Standby, Some(owner));
            }
        }
    }
}

fn bridges_state(manager: &SessionManager, fingerprint: &str) -> Option<BridgeState> {
    manager
        .hub()
        .bridges
        .claims("")
        .into_iter()
        .find(|c| c.fingerprint == fingerprint)
        .map(|c| c.state)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn claim(host: &str, state: BridgeState) -> BridgeClaim {
        BridgeClaim {
            channel: ChannelKind::Telegram,
            fingerprint: "fp".to_owned(),
            host: host.to_owned(),
            state,
            owner: None,
            since: Utc::now(),
        }
    }

    #[test]
    fn fingerprints_are_short_stable_and_channel_specific() {
        let a = token_fingerprint(ChannelKind::Telegram, "123:abc");
        assert_eq!(a.len(), 16);
        assert_eq!(a, token_fingerprint(ChannelKind::Telegram, " 123:abc "));
        assert_ne!(a, token_fingerprint(ChannelKind::Discord, "123:abc"));
        assert!(!a.contains("abc"));
    }

    #[test]
    fn a_new_bridge_stands_by_for_any_running_peer() {
        assert_eq!(yield_to("mini", false, &[]), None);
        assert_eq!(
            yield_to("alpha", false, &[claim("zulu", BridgeState::Running)]),
            Some("zulu".to_owned())
        );
        assert_eq!(
            yield_to("alpha", false, &[claim("zulu", BridgeState::Standby)]),
            None
        );
        // Our own claim reported back by a peer that lists us is ignored.
        assert_eq!(
            yield_to("Mini", false, &[claim("mini", BridgeState::Running)]),
            None
        );
    }

    #[test]
    fn two_running_bridges_resolve_by_host_name() {
        let peers = [claim("beta", BridgeState::Running)];
        assert_eq!(yield_to("alpha", true, &peers), None, "alpha keeps it");
        assert_eq!(
            yield_to("gamma", true, &peers),
            Some("beta".to_owned()),
            "gamma yields"
        );
    }

    #[test]
    fn local_bridges_report_claims() {
        let bridges = LocalBridges::default();
        bridges.set(ChannelKind::Telegram, "fp", BridgeState::Running, None);
        bridges.set(
            ChannelKind::Telegram,
            "fp",
            BridgeState::Standby,
            Some("mini".to_owned()),
        );
        let claims = bridges.claims("laptop");
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].host, "laptop");
        assert_eq!(claims[0].state, BridgeState::Standby);
        assert_eq!(claims[0].owner.as_deref(), Some("mini"));
        bridges.remove("fp");
        assert!(bridges.claims("laptop").is_empty());
    }
}
