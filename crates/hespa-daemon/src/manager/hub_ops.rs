//! Hub operations of the `SessionManager` (see [`crate::hub`]): sending `@bot@host`
//! requests and routing their replies back, running messages peers submitted here,
//! the hub overview and bridge ownership checks.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use chrono::Utc;
use hespa_proto::{
    BridgeClaim, DeliveryTarget, HubHostStatus, HubInboxItem, HubOverview, HubReply, HubRequest,
    HubRequestStatus, HubSubmission, HubTarget, InboxMode, NotifyKind, SessionKind,
};
use tracing::{debug, warn};
use uuid::Uuid;

use super::{DaemonBroadcast, ManagerError, SessionManager};
use crate::db::hub::HubInbound;
use crate::hub::peer_tokens::PeerGrant;
use crate::hub::{HubState, MAX_HUB_TEXT_BYTES, POLL_INTERVAL_SECS, inbound_text};
use crate::notify::Notification;

/// Requests shown in the hub view.
const OVERVIEW_REQUESTS: u32 = 50;
/// Remote Inbox items shown in the hub view.
const OVERVIEW_INBOX: usize = 100;
/// Most correlation ids answered per poll.
const MAX_POLL_IDS: usize = 200;

/// Polls open `@bot@host` requests every few seconds (cheap when none are open).
pub(crate) fn spawn_hub_poller(weak: Weak<SessionManager>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(POLL_INTERVAL_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            let Some(mgr) = weak.upgrade() else {
                break;
            };
            mgr.hub_poll_round().await;
        }
    });
}

/// Error text of a request the user cancelled.
const CANCELLED: &str = "cancelled";

/// The same failure for every request in `ids`.
fn failed_replies(ids: Vec<Uuid>, error: &str) -> Vec<HubReply> {
    ids.into_iter()
        .map(|correlation_id| HubReply {
            correlation_id,
            status: HubRequestStatus::Failed,
            reply: None,
            error: Some(error.to_owned()),
            updated_at: Utc::now(),
        })
        .collect()
}

fn reply_text(req: &HubRequest) -> String {
    match req.status {
        HubRequestStatus::Done => req
            .reply
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("(the bot finished without a text reply)")
            .to_owned(),
        _ => format!(
            "Failed: {}",
            req.error.as_deref().unwrap_or("unknown error")
        ),
    }
}

impl SessionManager {
    pub fn hub(&self) -> &HubState {
        &self.hub
    }

    /// Restores peer-side state after a restart and prunes old hub rows.
    pub(crate) fn hub_boot(&self) {
        match self.store.list_open_hub_inbound() {
            Ok(rows) => {
                let mut inbound = self.hub.lock_inbound();
                for row in rows {
                    if row.status == HubRequestStatus::Running {
                        let _ = self.store.update_hub_inbound(
                            row.correlation_id,
                            HubRequestStatus::Failed,
                            None,
                            Some("the peer daemon restarted during the turn"),
                        );
                    } else {
                        inbound.insert(row.correlation_id);
                    }
                }
            }
            Err(err) => warn!(error = %err, "failed restoring hub submissions"),
        }
        if let Err(err) = self.store.prune_hub() {
            warn!(error = %err, "failed pruning old hub requests");
        }
    }

    fn broadcast_hub_request(&self, req: &HubRequest) {
        let _ = self
            .tx
            .send(DaemonBroadcast::HubRequestUpdated(Box::new(req.clone())));
    }

    // -- hub side --------------------------------------------------------------

    /// Sends `text` to `target` (`bot@host`); the reply goes to `origin` (default: Inbox).
    /// A message from a channel chat that cannot be sent gets the reason in that chat.
    pub async fn hub_send(
        &self,
        target: &str,
        text: &str,
        origin: Option<DeliveryTarget>,
    ) -> Result<HubRequest, ManagerError> {
        let result = self.hub_send_inner(target, text, origin.clone()).await;
        if let (Err(err), Some(DeliveryTarget::Channel { channel, chat })) = (&result, &origin) {
            let _ = self.tx.send(DaemonBroadcast::ChannelDelivery(Box::new(
                hespa_proto::ChannelDelivery {
                    id: Uuid::new_v4(),
                    channel: *channel,
                    chat: chat.clone(),
                    bot_id: Uuid::nil(),
                    session_id: None,
                    title: format!("@{}", target.trim().trim_start_matches('@')),
                    text: format!("Not sent: {err}"),
                    created_at: Utc::now(),
                    files: Vec::new(),
                },
            )));
        }
        result
    }

    async fn hub_send_inner(
        &self,
        target: &str,
        text: &str,
        origin: Option<DeliveryTarget>,
    ) -> Result<HubRequest, ManagerError> {
        let target = HubTarget::parse(target).ok_or_else(|| {
            ManagerError::Mesh(format!(
                "`{}` is not a hub address; use bot@host (e.g. coder@mini)",
                target.trim()
            ))
        })?;
        let text = text.trim();
        if text.is_empty() {
            return Err(ManagerError::Mesh("the message is empty".to_owned()));
        }
        if text.len() > MAX_HUB_TEXT_BYTES {
            return Err(ManagerError::Mesh(format!(
                "the message is longer than {} KiB",
                MAX_HUB_TEXT_BYTES / 1024
            )));
        }
        if target.host.eq_ignore_ascii_case(self.host_name()) {
            return Err(ManagerError::Mesh(format!(
                "`{}` is this host; address the bot as @{}",
                target.host, target.bot
            )));
        }
        let (ws_url, token) = self.resolve_host_endpoint(&target.host)?;
        let now = Utc::now();
        let mut req = HubRequest {
            correlation_id: Uuid::new_v4(),
            host: target.host.clone(),
            bot: target.bot.clone(),
            text: text.to_owned(),
            origin,
            status: HubRequestStatus::Queued,
            reply: None,
            error: None,
            delivered: false,
            created_at: now,
            updated_at: now,
        };
        self.store.insert_hub_request(&req)?;
        let submission = HubSubmission {
            correlation_id: req.correlation_id,
            bot: target.bot,
            text: text.to_owned(),
            from_host: self.host_name().to_owned(),
        };
        if let Err(err) =
            crate::mesh::hub_submit_with_auth(&ws_url, token.as_deref(), submission).await
        {
            // Failed before the peer accepted it: report it to the sender directly
            // instead of routing a failure back to the origin.
            if let Some(updated) = self.store.update_hub_request(
                req.correlation_id,
                HubRequestStatus::Failed,
                None,
                Some(&err),
            )? {
                req = updated;
            }
            self.store.mark_hub_request_delivered(req.correlation_id)?;
            req.delivered = true;
            self.broadcast_hub_request(&req);
            return Err(ManagerError::Mesh(format!(
                "{} did not accept the message: {err}",
                req.host
            )));
        }
        self.broadcast_hub_request(&req);
        Ok(req)
    }

    /// One poll round: open requests are polled per host; finished ones are delivered.
    pub(crate) async fn hub_poll_round(&self) {
        let _serial = self.hub.poll_lock.lock().await;
        let pending = match self.store.list_pending_hub_requests() {
            Ok(p) => p,
            Err(err) => {
                warn!(error = %err, "failed listing open hub requests");
                return;
            }
        };
        if pending.is_empty() {
            return;
        }
        let mut by_host: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
        for req in &pending {
            if req.status.is_final() {
                self.deliver_hub_result(req);
            } else {
                by_host
                    .entry(req.host.clone())
                    .or_default()
                    .push(req.correlation_id);
            }
        }
        for (host, ids) in by_host {
            let replies = match self.resolve_host_endpoint(&host) {
                Ok((ws_url, token)) => {
                    match crate::mesh::hub_poll_with_auth(&ws_url, token.as_deref(), ids.clone())
                        .await
                    {
                        Ok(replies) => {
                            self.hub.peer_reachable(&host);
                            replies
                        }
                        Err(err) => {
                            debug!(%host, error = %err, "hub poll failed");
                            // Unreachable for now: keep the requests open until the
                            // peer has been offline for `[hub] offline_timeout_secs`.
                            let Some(offline) =
                                self.hub.peer_unreachable(&host, std::time::Instant::now())
                            else {
                                continue;
                            };
                            let error = format!(
                                "{host} has been offline for {} s ({err})",
                                offline.as_secs()
                            );
                            failed_replies(ids, &error)
                        }
                    }
                }
                Err(err) => failed_replies(ids, &err.to_string()),
            };
            for reply in replies {
                self.apply_hub_reply(&reply);
            }
        }
    }

    /// Applies `[hub]` (how long a peer may stay offline while it holds open requests).
    pub fn set_hub_config(&self, config: &hespa_proto::HubConfig) {
        self.hub
            .set_offline_timeout_secs(config.offline_timeout_secs);
    }

    /// Gives up on an open request: it fails as cancelled and is no longer polled. A
    /// message that came from a channel chat gets a note there; the Inbox gets nothing
    /// (the user cancelled it themselves).
    pub async fn hub_cancel(&self, correlation_id: Uuid) -> Result<HubRequest, ManagerError> {
        let _serial = self.hub.poll_lock.lock().await;
        let req = self
            .store
            .get_hub_request(correlation_id)?
            .ok_or_else(|| ManagerError::Mesh(format!("no hub request {correlation_id}")))?;
        if req.status.is_final() {
            return Err(ManagerError::Mesh(format!(
                "the request to @{} already {}",
                req.target(),
                if req.status == HubRequestStatus::Done {
                    "has its reply"
                } else {
                    "failed"
                }
            )));
        }
        let Some(mut updated) = self.store.update_hub_request(
            correlation_id,
            HubRequestStatus::Failed,
            None,
            Some(CANCELLED),
        )?
        else {
            return Ok(req);
        };
        if let Some(DeliveryTarget::Channel { channel, chat }) = &updated.origin {
            let _ = self.tx.send(DaemonBroadcast::ChannelDelivery(Box::new(
                hespa_proto::ChannelDelivery {
                    id: correlation_id,
                    channel: *channel,
                    chat: chat.clone(),
                    bot_id: Uuid::nil(),
                    session_id: None,
                    title: format!("@{}", updated.target()),
                    text: "Cancelled.".to_owned(),
                    created_at: Utc::now(),
                    files: Vec::new(),
                },
            )));
        }
        self.store.mark_hub_request_delivered(correlation_id)?;
        updated.delivered = true;
        self.broadcast_hub_request(&updated);
        Ok(updated)
    }

    fn apply_hub_reply(&self, reply: &HubReply) {
        match self.store.update_hub_request(
            reply.correlation_id,
            reply.status,
            reply.reply.as_deref(),
            reply.error.as_deref(),
        ) {
            Ok(Some(updated)) => {
                self.broadcast_hub_request(&updated);
                if updated.status.is_final() {
                    self.deliver_hub_result(&updated);
                }
            }
            Ok(None) => {}
            Err(err) => warn!(error = %err, "failed updating a hub request"),
        }
    }

    /// Routes a finished request's reply (or failure) back to where it came from.
    fn deliver_hub_result(&self, req: &HubRequest) {
        if req.delivered || !req.status.is_final() {
            return;
        }
        let title = format!("@{}", req.target());
        let text = reply_text(req);
        let kind = if req.status == HubRequestStatus::Done {
            NotifyKind::Inbox
        } else {
            NotifyKind::Failure
        };
        match &req.origin {
            Some(DeliveryTarget::Channel { channel, chat }) => {
                let _ = self.tx.send(DaemonBroadcast::ChannelDelivery(Box::new(
                    hespa_proto::ChannelDelivery {
                        id: req.correlation_id,
                        channel: *channel,
                        chat: chat.clone(),
                        bot_id: Uuid::nil(),
                        session_id: None,
                        title,
                        text,
                        created_at: Utc::now(),
                        files: Vec::new(),
                    },
                )));
            }
            Some(DeliveryTarget::Ntfy) => {
                self.notifier
                    .send_ntfy_only(Notification::new(kind, title, text));
            }
            Some(DeliveryTarget::Inbox) | None => {
                self.notifier.send(Notification::new(kind, title, text));
            }
        }
        if let Err(err) = self.store.mark_hub_request_delivered(req.correlation_id) {
            warn!(error = %err, "failed marking a hub reply delivered");
        } else if let Ok(Some(updated)) = self.store.get_hub_request(req.correlation_id) {
            self.broadcast_hub_request(&updated);
        }
    }

    /// The hub view. With `include_remote`, every registered peer is asked for its bots,
    /// unread Inbox items and bridge claims (best effort, concurrently).
    pub async fn hub_overview(&self, include_remote: bool) -> Result<HubOverview, ManagerError> {
        let mut overview = HubOverview {
            host_name: self.host_name().to_owned(),
            requests: self.store.list_hub_requests(OVERVIEW_REQUESTS)?,
            bridges: self.hub.bridges.claims(self.host_name()),
            tokens: self.hub.tokens.list(),
            ..HubOverview::default()
        };
        let hosts = self.store.list_hosts()?;
        if !include_remote {
            overview.hosts = hosts
                .into_iter()
                .map(|h| HubHostStatus {
                    name: h.name,
                    connected: false,
                    error: None,
                    bots: Vec::new(),
                    inbox_unread: 0,
                })
                .collect();
            return Ok(overview);
        }
        let auth_envs = self.store.list_host_auth_envs()?;
        let fetches = hosts.iter().map(|host| {
            let token = crate::mesh::resolve_peer_auth_token(
                &host.name,
                auth_envs.get(&host.id).map(String::as_str),
            );
            async move {
                let res =
                    crate::mesh::fetch_hub_peer_with_auth(&host.ws_url, token.as_deref()).await;
                (host.name.clone(), res)
            }
        });
        for (name, res) in futures_util::future::join_all(fetches).await {
            match res {
                Ok(peer) => {
                    overview.hosts.push(HubHostStatus {
                        name: name.clone(),
                        connected: true,
                        error: None,
                        bots: peer.bots,
                        inbox_unread: peer.inbox.len(),
                    });
                    overview
                        .inbox
                        .extend(peer.inbox.into_iter().map(|item| HubInboxItem {
                            host: name.clone(),
                            item,
                        }));
                    overview.bridges.extend(peer.claims);
                }
                Err(err) => overview.hosts.push(HubHostStatus {
                    name,
                    connected: false,
                    error: Some(err),
                    bots: Vec::new(),
                    inbox_unread: 0,
                }),
            }
        }
        overview
            .inbox
            .sort_by_key(|i| std::cmp::Reverse(i.item.created_at));
        overview.inbox.truncate(OVERVIEW_INBOX);
        Ok(overview)
    }

    /// Bridge claims of reachable peers for `fingerprint`, and whether this host should
    /// stand by for one of them (see [`crate::hub::bridges::yield_to`]).
    pub async fn bridge_owner_elsewhere(
        &self,
        fingerprint: &str,
        running_locally: bool,
    ) -> Option<String> {
        let hosts = self.store.list_hosts().ok()?;
        if hosts.is_empty() {
            return None;
        }
        let auth_envs = self.store.list_host_auth_envs().unwrap_or_default();
        let fetches = hosts.iter().map(|host| {
            let token = crate::mesh::resolve_peer_auth_token(
                &host.name,
                auth_envs.get(&host.id).map(String::as_str),
            );
            async move {
                crate::mesh::fetch_bridge_claims_with_auth(&host.ws_url, token.as_deref()).await
            }
        });
        let claims: Vec<BridgeClaim> = futures_util::future::join_all(fetches)
            .await
            .into_iter()
            .filter_map(Result::ok)
            .flatten()
            .filter(|c| c.fingerprint == fingerprint)
            .collect();
        crate::hub::bridges::yield_to(self.host_name(), running_locally, &claims)
    }

    // -- peer side -------------------------------------------------------------

    /// Queues a message a peer submitted on the bot's Main session.
    ///
    /// **Trust:** peer tokens are issued by the operator to their own hosts, so a peer's
    /// message is trusted operator input, like a message typed into the TUI. It is queued
    /// on Main with the bot's own permission mode and never taints the session (tainted
    /// content cannot enter Main anyway). The hub only forwards trusted input: the
    /// operator's clients and allowlisted Telegram / Discord / Slack users; untrusted
    /// sources (email, webhooks, feed / calendar watches, GitHub) have no `@bot@host`
    /// path, and tainted sessions cannot reach the hub through MCP.
    pub(crate) async fn hub_submit(
        self: &Arc<Self>,
        grant: &PeerGrant,
        submission: HubSubmission,
    ) -> Result<Uuid, ManagerError> {
        let cid = submission.correlation_id;
        let text = submission.text.trim();
        if text.is_empty() || text.len() > MAX_HUB_TEXT_BYTES {
            return Err(ManagerError::Mesh(format!(
                "the message must be 1 byte to {} KiB",
                MAX_HUB_TEXT_BYTES / 1024
            )));
        }
        if let Some(existing) = self.store.get_hub_inbound(cid)? {
            return if existing.token_id == grant.token_id {
                Ok(cid)
            } else {
                Err(ManagerError::Mesh(
                    "correlation id already in use".to_owned(),
                ))
            };
        }
        let bots = self.store.list_bots()?;
        let bot = bots
            .iter()
            .find(|b| b.name == submission.bot)
            .or_else(|| {
                bots.iter()
                    .find(|b| b.name.eq_ignore_ascii_case(&submission.bot))
            })
            .ok_or_else(|| {
                let names: Vec<&str> = bots.iter().map(|b| b.name.as_str()).collect();
                ManagerError::Mesh(format!(
                    "bot `{}` not found on {} (bots: {})",
                    submission.bot,
                    self.host_name(),
                    if names.is_empty() {
                        "none".to_owned()
                    } else {
                        names.join(", ")
                    }
                ))
            })?;
        let main = self
            .store
            .list_sessions(bot.id)?
            .into_iter()
            .find(|s| s.kind == SessionKind::Main)
            .ok_or(ManagerError::NoMainSession(bot.id))?;
        self.store.insert_hub_inbound(&HubInbound {
            correlation_id: cid,
            token_id: grant.token_id.clone(),
            from_host: submission.from_host.clone(),
            bot_id: bot.id,
            session_id: main.id,
            status: HubRequestStatus::Queued,
            reply: None,
            error: None,
            updated_at: Utc::now(),
        })?;
        self.hub.lock_inbound().insert(cid);
        if let Err(err) = self
            .send_message(
                main.id,
                cid,
                inbound_text(&submission.from_host, text),
                InboxMode::Queue,
            )
            .await
        {
            self.hub.lock_inbound().remove(&cid);
            let _ = self.store.update_hub_inbound(
                cid,
                HubRequestStatus::Failed,
                None,
                Some(&err.to_string()),
            );
            return Err(err);
        }
        Ok(cid)
    }

    /// States of earlier submissions; only those of the polling token are visible.
    pub(crate) async fn hub_poll(&self, grant: &PeerGrant, ids: &[Uuid]) -> Vec<HubReply> {
        let mut replies = Vec::new();
        for &cid in ids.iter().take(MAX_POLL_IDS) {
            let row = self
                .store
                .get_hub_inbound(cid)
                .ok()
                .flatten()
                .filter(|r| r.token_id == grant.token_id);
            let Some(mut row) = row else {
                replies.push(HubReply {
                    correlation_id: cid,
                    status: HubRequestStatus::Failed,
                    reply: None,
                    error: Some(format!("{} does not know this request", self.host_name())),
                    updated_at: Utc::now(),
                });
                continue;
            };
            let tracked = self.hub.lock_active().values().any(|c| *c == cid);
            if row.status == HubRequestStatus::Running
                && !tracked
                && !self.is_session_running(row.session_id).await
            {
                let error = "the turn ended without a reply (interrupted)";
                let _ =
                    self.store
                        .update_hub_inbound(cid, HubRequestStatus::Failed, None, Some(error));
                row.status = HubRequestStatus::Failed;
                row.error = Some(error.to_owned());
            }
            replies.push(row.to_reply());
        }
        replies
    }

    /// Binds a starting turn to the hub submission it carries.
    pub(crate) fn hub_turn_started(&self, session_id: Uuid, delivery_id: Uuid) {
        if !self.hub.lock_inbound().remove(&delivery_id) {
            return;
        }
        self.hub.lock_active().insert(session_id, delivery_id);
        if let Err(err) =
            self.store
                .update_hub_inbound(delivery_id, HubRequestStatus::Running, None, None)
        {
            warn!(error = %err, "failed marking a hub submission running");
        }
    }

    /// Stores the reply of a finished hub turn for the submitting peer to poll.
    pub(crate) fn hub_turn_finished(
        &self,
        session_id: Uuid,
        failed: bool,
        reply: &str,
        error: Option<&str>,
    ) {
        let Some(cid) = self.hub.lock_active().get(&session_id).copied() else {
            return;
        };
        let result = if failed {
            self.store.update_hub_inbound(
                cid,
                HubRequestStatus::Failed,
                Some(reply.trim()).filter(|r| !r.is_empty()),
                Some(
                    error
                        .map(str::trim)
                        .filter(|e| !e.is_empty())
                        .unwrap_or("the turn failed"),
                ),
            )
        } else {
            self.store
                .update_hub_inbound(cid, HubRequestStatus::Done, Some(reply.trim()), None)
        };
        if let Err(err) = result {
            warn!(error = %err, "failed storing a hub reply");
        }
        self.hub.lock_active().remove(&session_id);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peer_messages_are_trusted_operator_input_on_main() {
        use super::super::race_tests::{ManualFactory, bot_spec, wait_for_sends};
        use hespa_proto::{PeerScope, PermissionMode};

        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("ws")).unwrap();
        let store = Arc::new(crate::db::Store::open(tmp.path()).unwrap());
        let factory = ManualFactory::default();
        let mgr = SessionManager::new(
            Arc::clone(&store),
            Arc::new(factory.clone()),
            None,
            "peer-host".to_owned(),
        );
        let spec = bot_spec(&tmp);
        assert_eq!(spec.permissions, PermissionMode::BypassPermissions);
        let (bot, main) = mgr.create_bot(&spec).unwrap();
        let grant = PeerGrant {
            token_id: "t1".to_owned(),
            name: "laptop".to_owned(),
            scopes: vec![PeerScope::Message],
        };
        let cid = Uuid::new_v4();
        mgr.hub_submit(
            &grant,
            HubSubmission {
                correlation_id: cid,
                bot: bot.name.clone(),
                text: "run the tests".to_owned(),
                from_host: "laptop".to_owned(),
            },
        )
        .await
        .unwrap();

        let sends = wait_for_sends(&factory, 1).await;
        assert_eq!(sends[0].delivery_id, cid);
        assert!(sends[0].text.starts_with("[via hub from laptop]"));
        // Trusted: Main is not tainted and the engine keeps the bot's own mode.
        assert!(!mgr.is_session_untrusted(main.id).await);
        let launches = factory.launches().await;
        assert_eq!(launches[0].permissions, PermissionMode::BypassPermissions);
    }

    fn open_request(host: &str) -> HubRequest {
        let now = Utc::now();
        HubRequest {
            correlation_id: Uuid::new_v4(),
            host: host.to_owned(),
            bot: "coder".to_owned(),
            text: "run the benchmarks".to_owned(),
            origin: None,
            status: HubRequestStatus::Queued,
            reply: None,
            error: None,
            delivered: false,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn requests_to_an_offline_peer_time_out_or_can_be_cancelled() {
        use super::super::race_tests::ManualFactory;

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::db::Store::open(tmp.path()).unwrap());
        let mgr = SessionManager::new(
            Arc::clone(&store),
            Arc::new(ManualFactory::default()),
            None,
            "hub-host".to_owned(),
        );
        // A port nothing listens on: every poll fails right away.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        mgr.add_host("mini", &format!("ws://127.0.0.1:{port}"), None)
            .unwrap();
        let waiting = open_request("mini");
        let cancelled = open_request("mini");
        store.insert_hub_request(&waiting).unwrap();
        store.insert_hub_request(&cancelled).unwrap();

        // Within the timeout the requests stay open.
        mgr.set_hub_config(&hespa_proto::HubConfig {
            offline_timeout_secs: 1,
        });
        mgr.hub_poll_round().await;
        let req = store
            .get_hub_request(waiting.correlation_id)
            .unwrap()
            .unwrap();
        assert_eq!(req.status, HubRequestStatus::Queued);

        // Cancelling fails the request at once and marks it handled.
        let req = mgr.hub_cancel(cancelled.correlation_id).await.unwrap();
        assert_eq!(req.status, HubRequestStatus::Failed);
        assert_eq!(req.error.as_deref(), Some(CANCELLED));
        assert!(req.delivered);
        assert!(mgr.hub_cancel(cancelled.correlation_id).await.is_err());

        // Past the timeout the open request fails as offline and is delivered.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        mgr.hub_poll_round().await;
        let req = store
            .get_hub_request(waiting.correlation_id)
            .unwrap()
            .unwrap();
        assert_eq!(req.status, HubRequestStatus::Failed);
        assert!(
            req.error
                .as_deref()
                .unwrap()
                .contains("mini has been offline")
        );
        assert!(req.delivered);
        // The cancelled request kept its own reason.
        let req = store
            .get_hub_request(cancelled.correlation_id)
            .unwrap()
            .unwrap();
        assert_eq!(req.error.as_deref(), Some(CANCELLED));
    }

    #[test]
    fn offline_clock_restarts_when_the_peer_answers() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = HubState::open(tmp.path());
        let start = std::time::Instant::now();
        hub.set_offline_timeout_secs(30);
        assert!(hub.peer_unreachable("Mini", start).is_none());
        assert!(
            hub.peer_unreachable("mini", start + Duration::from_secs(29))
                .is_none()
        );
        assert_eq!(
            hub.peer_unreachable("mini", start + Duration::from_secs(31)),
            Some(Duration::from_secs(31))
        );
        hub.peer_reachable("MINI");
        let later = start + Duration::from_secs(40);
        assert!(hub.peer_unreachable("mini", later).is_none());
        // `0` waits indefinitely.
        hub.set_offline_timeout_secs(0);
        assert!(
            hub.peer_unreachable("mini", later + Duration::from_secs(3600))
                .is_none()
        );
    }

    #[test]
    fn reply_text_covers_empty_and_failed_requests() {
        let now = Utc::now();
        let mut req = HubRequest {
            correlation_id: Uuid::new_v4(),
            host: "mini".to_owned(),
            bot: "coder".to_owned(),
            text: "hi".to_owned(),
            origin: None,
            status: HubRequestStatus::Done,
            reply: Some("  ".to_owned()),
            error: None,
            delivered: false,
            created_at: now,
            updated_at: now,
        };
        assert!(reply_text(&req).contains("without a text reply"));
        req.reply = Some("all green".to_owned());
        assert_eq!(reply_text(&req), "all green");
        req.status = HubRequestStatus::Failed;
        req.error = Some("bot not found".to_owned());
        assert_eq!(reply_text(&req), "Failed: bot not found");
    }
}
