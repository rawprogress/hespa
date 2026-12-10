//! Native desktop (macOS Notification Center / Linux `notify-send`), optional `ntfy`
//! and Web Push notifications.
//!
//! All notifications are dispatched asynchronously in background tasks so they
//! never block engine turns or WebSocket frame handling. Each notification has a
//! [`NotifyKind`] that decides its priority, whether it gets through quiet hours, and
//! whether it carries Allow/Deny actions (permission prompts).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hespa_proto::{NotificationConfig, NotifyKind, NotifyPriority};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;
use tokio::sync::RwLock;
use tokio::time::timeout;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::remote::RemoteAccess;
use crate::remote::action::ActionDecision;
use crate::remote::push::{self, PushOptions};
use crate::remote::quiet::{self, Delivery};

const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY_CHARS: usize = 240;

/// Web Push messages wait this long at the push service for an offline device.
const PUSH_TTL_SECS: u32 = 6 * 3600;

/// One notification with its category and optional session / prompt context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub kind: NotifyKind,
    pub title: String,
    pub body: String,
    /// Session the notification is about (deep link target).
    pub session_id: Option<Uuid>,
    /// Pending prompt request id (enables Allow/Deny for [`NotifyKind::Permission`]).
    pub request_id: Option<String>,
    /// Per-event priority; `None` uses the kind's `[notifications.priority]`.
    pub priority: Option<NotifyPriority>,
}

impl Notification {
    pub fn new(kind: NotifyKind, title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into().trim().to_owned(),
            body: truncate_chars(body.into().trim(), MAX_BODY_CHARS),
            session_id: None,
            request_id: None,
            priority: None,
        }
    }

    /// Overrides the kind's priority for this one notification.
    #[must_use]
    pub fn with_priority(mut self, priority: NotifyPriority) -> Self {
        self.priority = Some(priority);
        self
    }

    #[must_use]
    pub fn session(mut self, session_id: Uuid) -> Self {
        self.session_id = Some(session_id);
        self
    }

    #[must_use]
    pub fn prompt(mut self, session_id: Uuid, request_id: &str) -> Self {
        self.session_id = Some(session_id);
        self.request_id = Some(request_id.to_owned());
        self
    }

    /// Allow/Deny actions apply to permission prompts with a known request id.
    fn has_actions(&self) -> bool {
        self.kind == NotifyKind::Permission
            && self.session_id.is_some()
            && self.request_id.is_some()
    }
}

/// Action tokens for one permission notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionTokens {
    pub allow: String,
    pub deny: String,
}

/// Most notifications kept for the quiet-hours summary (older ones are only counted).
const HELD_CAP: usize = 100;
/// Lines listed in the quiet-hours summary body.
const SUMMARY_LINES: usize = 8;
/// How often a pending quiet-hours summary checks whether quiet hours ended.
const FLUSH_INTERVAL: Duration = Duration::from_secs(30);

/// Held notifications and escalation progress survive daemon restarts (e.g. an
/// auto-update during quiet hours) in `<data_dir>/notify_state.json`.
pub const STATE_FILE: &str = "notify_state.json";
/// Persisted entries older than this are dropped on load.
const STATE_MAX_AGE_HOURS: i64 = 24;

/// One notification held during quiet hours.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Held {
    title: String,
    priority: NotifyPriority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<Uuid>,
    held_at: DateTime<Utc>,
}

/// Escalation progress of one Needs-You item (see `manager::escalation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escalation {
    /// When the item was last alerted (the original alert or a reminder).
    pub last_sent: DateTime<Utc>,
    /// Reminders sent so far.
    pub retries: u32,
}

/// Quiet-hours queue and escalation tracker (persisted as [`STATE_FILE`]).
#[derive(Debug, Default, Serialize, Deserialize)]
struct NotifyState {
    #[serde(default)]
    held: Vec<Held>,
    /// Held beyond [`HELD_CAP`].
    #[serde(default)]
    overflow: usize,
    /// Escalation progress per Needs-You item id.
    #[serde(default)]
    escalations: HashMap<String, Escalation>,
    /// A flusher task is waiting for quiet hours to end.
    #[serde(skip)]
    flusher: bool,
}

impl NotifyState {
    fn load(path: &Path, now: DateTime<Utc>) -> Self {
        let mut state = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes).unwrap_or_else(|err| {
                warn!(error = %err, "ignoring unreadable notification state file");
                Self::default()
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                warn!(error = %err, "failed reading notification state file");
                Self::default()
            }
        };
        state.prune(now);
        state
    }

    fn prune(&mut self, now: DateTime<Utc>) {
        let cutoff = now - chrono::Duration::hours(STATE_MAX_AGE_HOURS);
        self.held.retain(|h| h.held_at >= cutoff);
        if self.held.is_empty() {
            self.overflow = 0;
        }
        self.escalations.retain(|_, e| e.last_sent >= cutoff);
    }
}

/// Result of [`Notifier::flush_held_if_due`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldFlush {
    /// Quiet hours are still on.
    Waiting,
    /// Flushed; the summary that was delivered, if anything was held.
    Done(Option<Notification>),
}

/// Non-blocking desktop & phone push notifier.
#[derive(Debug, Clone)]
pub struct Notifier {
    config: Arc<RwLock<NotificationConfig>>,
    client: reqwest::Client,
    remote: Option<Arc<RemoteAccess>>,
    state: Arc<Mutex<NotifyState>>,
    /// `None` = in memory only (tests, no data dir).
    state_path: Option<Arc<PathBuf>>,
}

impl Default for Notifier {
    fn default() -> Self {
        Self::new(NotificationConfig::default())
    }
}

impl Notifier {
    pub fn new(config: NotificationConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(NOTIFY_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self::with_client(config, client)
    }

    pub fn with_client(config: NotificationConfig, client: reqwest::Client) -> Self {
        Self {
            config: Arc::new(RwLock::new(config)),
            client,
            remote: None,
            state: Arc::new(Mutex::new(NotifyState::default())),
            state_path: None,
        }
    }

    /// Persists held notifications and escalation progress in `<data_dir>/`
    /// [`STATE_FILE`] (loaded now; entries older than 24 h are dropped). Call
    /// [`Notifier::resume_held`] once a runtime is up.
    #[must_use]
    pub fn with_state_dir(mut self, data_dir: &Path) -> Self {
        let path = data_dir.join(STATE_FILE);
        *self.lock_state() = NotifyState::load(&path, Utc::now());
        self.state_path = Some(Arc::new(path));
        self
    }

    fn lock_state(&self) -> MutexGuard<'_, NotifyState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn persist(&self, state: &NotifyState) {
        let Some(path) = &self.state_path else {
            return;
        };
        match serde_json::to_vec_pretty(state) {
            Ok(bytes) => {
                if let Err(err) = hespa_engine::secure_file::write_private_file_atomic(path, &bytes)
                {
                    warn!(error = %err, "failed persisting notification state");
                }
            }
            Err(err) => warn!(error = %err, "failed serializing notification state"),
        }
    }

    /// Restarts the end-of-quiet-hours summary for notifications held before a restart.
    pub fn resume_held(&self) {
        let start = {
            let mut state = self.lock_state();
            !state.held.is_empty() && !std::mem::replace(&mut state.flusher, true)
        };
        if start {
            debug!("resuming held quiet-hours notifications after restart");
            self.spawn_flusher();
        }
    }

    /// Runs `f` on the escalation tracker and persists it when it changed.
    pub fn update_escalations<R>(
        &self,
        f: impl FnOnce(&mut HashMap<String, Escalation>) -> R,
    ) -> R {
        let mut state = self.lock_state();
        let before = state.escalations.clone();
        let out = f(&mut state.escalations);
        if state.escalations != before {
            self.persist(&state);
        }
        out
    }

    /// Needs-You items currently tracked for escalation.
    pub fn escalating_count(&self) -> usize {
        self.lock_state().escalations.len()
    }

    /// Enables Web Push, notification actions and deep links via the remote-access state.
    #[must_use]
    pub fn with_remote(mut self, remote: Arc<RemoteAccess>) -> Self {
        self.remote = Some(remote);
        self
    }

    pub async fn set_config(&self, config: NotificationConfig) {
        for problem in quiet::validate(&config) {
            warn!(%problem, "ignoring invalid [notifications] quiet-hours setting");
        }
        *self.config.write().await = config;
    }

    pub async fn config(&self) -> NotificationConfig {
        self.config.read().await.clone()
    }

    /// Effective priority of `kind` without waiting (built-in default while the
    /// configuration is being replaced).
    pub fn priority_hint(&self, kind: NotifyKind) -> NotifyPriority {
        self.config
            .try_read()
            .map(|cfg| cfg.priority_for(kind))
            .unwrap_or_else(|_| kind.default_priority())
    }

    /// Notifications waiting for the end of quiet hours.
    pub fn held_count(&self) -> usize {
        let state = self.lock_state();
        state.held.len() + state.overflow
    }

    fn hold(&self, n: &Notification, priority: NotifyPriority) {
        let start_flusher = {
            let mut state = self.lock_state();
            if state.held.len() < HELD_CAP {
                state.held.push(Held {
                    title: n.title.clone(),
                    priority,
                    session_id: n.session_id,
                    held_at: Utc::now(),
                });
            } else {
                state.overflow += 1;
            }
            self.persist(&state);
            !std::mem::replace(&mut state.flusher, true)
        };
        debug!(
            kind = n.kind.as_str(),
            "holding notification until quiet hours end"
        );
        if start_flusher {
            self.spawn_flusher();
        }
    }

    fn spawn_flusher(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            // No runtime: the next `hold` / `resume_held` retries.
            self.lock_state().flusher = false;
            return;
        };
        let this = self.clone();
        handle.spawn(async move {
            loop {
                tokio::time::sleep(FLUSH_INTERVAL).await;
                if this.flush_held_if_due(Utc::now()).await != HeldFlush::Waiting {
                    break;
                }
            }
        });
    }

    /// Delivers the held notifications as one summary once quiet hours are over (or
    /// turned off). The state file is cleared only after the summary was handed to
    /// the channels, so a restart in between repeats it rather than losing it.
    pub async fn flush_held_if_due(&self, now: DateTime<Utc>) -> HeldFlush {
        let cfg = self.config.read().await.clone();
        if quiet::is_quiet(&cfg, now) {
            return HeldFlush::Waiting;
        }
        let (items, overflow) = {
            let mut state = self.lock_state();
            state.flusher = false;
            (
                std::mem::take(&mut state.held),
                std::mem::take(&mut state.overflow),
            )
        };
        let summary = summarize_held(&items, overflow);
        if let Some(summary) = &summary {
            let delivery = quiet::delivery_with_priority(&cfg, summary.kind, summary.priority, now);
            self.deliver_now(&cfg, summary, delivery).await;
            let state = self.lock_state();
            self.persist(&state);
        }
        HeldFlush::Done(summary)
    }

    /// Fires an update/system notification asynchronously without blocking the caller.
    /// Safe to invoke even outside an active Tokio runtime (no-ops cleanly).
    pub fn notify(&self, title: &str, body: &str) {
        self.send(Notification::new(NotifyKind::Update, title, body));
    }

    /// Fires `notification` asynchronously (no-op outside a Tokio runtime).
    pub fn send(&self, notification: Notification) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        handle.spawn(async move {
            this.deliver_event(&notification).await;
        });
    }

    /// Fires `notification` to the configured ntfy topic only (job `deliver_to = "ntfy"`).
    pub fn send_ntfy_only(&self, notification: Notification) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        handle.spawn(async move {
            if !this.deliver_ntfy_only(&notification).await {
                warn!("job output for ntfy was not delivered (no `[notifications] ntfy_url` or the push failed)");
            }
        });
    }

    /// Delivers `n` to the ntfy topic only; `false` when ntfy is not configured or failed.
    pub async fn deliver_ntfy_only(&self, n: &Notification) -> bool {
        let cfg = self.config.read().await.clone();
        let Some(url) = cfg
            .ntfy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let mut delivery = quiet::delivery_with_priority(&cfg, n.kind, n.priority, Utc::now());
        if delivery.hold {
            // Explicit ntfy targets are not held: they arrive silently instead.
            delivery.priority = NotifyPriority::Min;
        }
        let base_url = self.remote.as_ref().and_then(|r| r.cached_base_url());
        let headers = build_ntfy_headers(
            n,
            delivery,
            if cfg.ntfy_actions {
                base_url.as_deref()
            } else {
                None
            },
            None,
        );
        self.send_ntfy(url, cfg.ntfy_token_env.as_deref(), headers, &n.body)
            .await
    }

    /// Delivers a plain notification according to the current configuration.
    pub async fn deliver(&self, title: &str, body: &str) {
        self.deliver_event(&Notification::new(NotifyKind::Update, title, body))
            .await;
    }

    /// Delivers `n` to every configured channel; returns the channels it was handed to
    /// (`["held"]` while quiet hours hold it for the summary).
    pub async fn deliver_event(&self, n: &Notification) -> Vec<String> {
        let cfg = self.config.read().await.clone();
        let delivery = quiet::delivery_with_priority(&cfg, n.kind, n.priority, Utc::now());
        if delivery.hold {
            self.hold(n, delivery.priority);
            return vec!["held".to_owned()];
        }
        self.deliver_now(&cfg, n, delivery).await
    }

    async fn deliver_now(
        &self,
        cfg: &NotificationConfig,
        n: &Notification,
        delivery: Delivery,
    ) -> Vec<String> {
        let mut channels = Vec::new();

        if delivery.desktop {
            send_desktop_notification(&n.title, &n.body).await;
            channels.push("desktop".to_owned());
        }

        let tokens = match (&self.remote, n.has_actions()) {
            (Some(remote), true) => {
                n.session_id
                    .zip(n.request_id.as_deref())
                    .map(|(sid, rid)| ActionTokens {
                        allow: remote.issue_action(sid, rid, ActionDecision::Allow),
                        deny: remote.issue_action(sid, rid, ActionDecision::Deny),
                    })
            }
            _ => None,
        };
        let base_url = self.remote.as_ref().and_then(|r| r.cached_base_url());

        if let Some(url) = cfg
            .ntfy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let headers = build_ntfy_headers(
                n,
                delivery,
                if cfg.ntfy_actions {
                    base_url.as_deref()
                } else {
                    None
                },
                tokens.as_ref().filter(|_| cfg.ntfy_actions),
            );
            if self
                .send_ntfy(url, cfg.ntfy_token_env.as_deref(), headers, &n.body)
                .await
            {
                channels.push("ntfy".to_owned());
            }
        }

        if cfg.web_push
            && let Some(remote) = &self.remote
        {
            let sent = self
                .send_web_push(remote, cfg, n, delivery, tokens.as_ref())
                .await;
            if sent > 0 {
                channels.push(format!("web_push:{sent}"));
            }
        }
        channels
    }

    async fn send_ntfy(
        &self,
        url: &str,
        token_env: Option<&str>,
        headers: Vec<(&'static str, String)>,
        body: &str,
    ) -> bool {
        let mut req = self.client.post(url).body(body.to_owned());
        for (name, value) in headers {
            req = req.header(name, value);
        }

        if let Some(env_name) = token_env.map(str::trim).filter(|s| !s.is_empty())
            && let Ok(token) = std::env::var(env_name)
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                req = req.bearer_auth(trimmed);
            }
        }

        // The topic in the URL path acts as a shared secret: never log it.
        let endpoint = redact_ntfy_url(url);
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                debug!(%endpoint, "sent ntfy push notification");
                true
            }
            Ok(resp) => {
                warn!(%endpoint, status = %resp.status(), "ntfy push notification returned non-2xx");
                false
            }
            Err(err) => {
                warn!(%endpoint, error = %err.without_url(), "failed sending ntfy push notification");
                false
            }
        }
    }

    /// Sends `n` to every Web Push subscription; returns how many accepted it. Gone
    /// subscriptions (404/410) are removed.
    async fn send_web_push(
        &self,
        remote: &RemoteAccess,
        cfg: &NotificationConfig,
        n: &Notification,
        delivery: Delivery,
        tokens: Option<&ActionTokens>,
    ) -> usize {
        let Some(vapid) = remote.vapid() else {
            return 0;
        };
        let subs = remote.push_subscriptions();
        if subs.is_empty() {
            return 0;
        }
        let payload = build_web_push_payload(n, delivery, tokens);
        let Ok(payload) = serde_json::to_vec(&payload) else {
            return 0;
        };
        let subject = cfg
            .web_push_subject
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(push::DEFAULT_VAPID_SUBJECT);
        let opts = PushOptions {
            urgency: delivery.priority.web_push_urgency(),
            ttl_secs: PUSH_TTL_SECS,
            topic: n
                .request_id
                .as_deref()
                .map(|rid| format!("p{}", crate::hooks::sha256_hex(rid.as_bytes()))),
        };
        let now = Utc::now();
        let mut sent = 0;
        for sub in subs {
            let req = match push::build_request(vapid, subject, &sub, &payload, &opts, now) {
                Ok(r) => r,
                Err(err) => {
                    warn!(error = %err, "dropping unusable push subscription");
                    remote.remove_subscription(&sub.endpoint);
                    continue;
                }
            };
            let host = reqwest::Url::parse(&req.endpoint)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            let mut http = self.client.post(&req.endpoint).body(req.body);
            for (name, value) in req.headers {
                http = http.header(name, value);
            }
            match http.send().await {
                Ok(resp) if resp.status().is_success() => {
                    debug!(%host, "sent Web Push notification");
                    sent += 1;
                }
                Ok(resp)
                    if resp.status() == reqwest::StatusCode::NOT_FOUND
                        || resp.status() == reqwest::StatusCode::GONE =>
                {
                    debug!(%host, "push subscription expired; removing it");
                    remote.remove_subscription(&sub.endpoint);
                }
                Ok(resp) => {
                    warn!(%host, status = %resp.status(), "Web Push service rejected a notification");
                }
                Err(err) => {
                    warn!(%host, error = %err.without_url(), "failed sending Web Push notification");
                }
            }
        }
        sent
    }
}

/// ntfy `Tags` (emoji shortcodes) per kind.
const fn ntfy_tag(kind: NotifyKind) -> &'static str {
    match kind {
        NotifyKind::Permission => "lock",
        NotifyKind::Question => "question",
        NotifyKind::Plan => "memo",
        NotifyKind::TurnFinished => "white_check_mark",
        NotifyKind::Failure => "warning",
        NotifyKind::Inbox => "inbox_tray",
        NotifyKind::Update => "arrow_up",
    }
}

/// The quiet-hours summary for `held` (`None` when nothing was held).
fn summarize_held(held: &[Held], overflow: usize) -> Option<Notification> {
    let total = held.len() + overflow;
    if total == 0 {
        return None;
    }
    let priority = held
        .iter()
        .map(|h| h.priority)
        .max()
        .unwrap_or_default()
        .clamp(NotifyPriority::Default, NotifyPriority::High);
    let mut lines: Vec<String> = held
        .iter()
        .take(SUMMARY_LINES)
        .map(|h| format!("• {}", h.title))
        .collect();
    let rest = total.saturating_sub(lines.len());
    if rest > 0 {
        lines.push(format!("+{rest} more"));
    }
    let title = if total == 1 {
        "Hespa: 1 notification during quiet hours".to_owned()
    } else {
        format!("Hespa: {total} notifications during quiet hours")
    };
    let mut n =
        Notification::new(NotifyKind::Inbox, title, lines.join("\n")).with_priority(priority);
    let first = held.first().and_then(|h| h.session_id);
    if first.is_some() && held.iter().all(|h| h.session_id == first) {
        n.session_id = first;
    }
    Some(n)
}

/// Deep link into the Web PWA for a session (`<base>/?session=<id>`).
fn session_link(base_url: &str, session_id: Option<Uuid>) -> String {
    let base = base_url.trim_end_matches('/');
    match session_id {
        Some(id) => format!("{base}/?session={id}"),
        None => format!("{base}/"),
    }
}

/// Builds ntfy request headers: `Title`, `Priority`, `Tags`, and — when the base URL
/// is known — a `Click` deep link plus `Actions` (Allow / Deny calling the daemon with
/// single-use action tokens, and Open).
pub fn build_ntfy_headers(
    n: &Notification,
    delivery: Delivery,
    base_url: Option<&str>,
    tokens: Option<&ActionTokens>,
) -> Vec<(&'static str, String)> {
    let tags = match delivery.priority {
        NotifyPriority::Urgent => format!("rotating_light,{}", ntfy_tag(n.kind)),
        NotifyPriority::High => format!("exclamation,{}", ntfy_tag(n.kind)),
        _ => ntfy_tag(n.kind).to_owned(),
    };
    let mut headers = vec![
        ("Title", sanitize_header_value(&n.title)),
        ("Priority", delivery.priority.ntfy_level().to_string()),
        ("Tags", tags),
    ];
    if let Some(base) = base_url.map(str::trim).filter(|b| !b.is_empty()) {
        let open = session_link(base, n.session_id);
        headers.push(("Click", sanitize_header_value(&open)));
        let base = base.trim_end_matches('/');
        let mut actions = Vec::new();
        if let Some(t) = tokens {
            actions.push(format!(
                "http, Allow, {base}/push/action/{}, method=POST, clear=true",
                t.allow
            ));
            actions.push(format!(
                "http, Deny, {base}/push/action/{}, method=POST, clear=true",
                t.deny
            ));
        }
        actions.push(format!("view, Open, {open}"));
        headers.push(("Actions", sanitize_header_value(&actions.join("; "))));
    }
    headers
}

/// Builds the (encrypted-later) Web Push JSON payload the service worker displays.
pub fn build_web_push_payload(
    n: &Notification,
    delivery: Delivery,
    tokens: Option<&ActionTokens>,
) -> serde_json::Value {
    let url = n
        .session_id
        .map_or_else(|| "/".to_owned(), |id| format!("/?session={id}"));
    let tag = match (&n.request_id, n.session_id) {
        (Some(rid), _) => format!("prompt-{}", &crate::hooks::sha256_hex(rid.as_bytes())[..16]),
        (None, Some(sid)) => format!("{}-{sid}", n.kind.as_str()),
        (None, None) => n.kind.as_str().to_owned(),
    };
    let actions: Vec<serde_json::Value> = tokens
        .map(|t| {
            vec![
                json!({ "action": "allow", "title": "Allow", "token": t.allow }),
                json!({ "action": "deny", "title": "Deny", "token": t.deny }),
            ]
        })
        .unwrap_or_default();
    json!({
        "v": 1,
        "kind": n.kind.as_str(),
        "title": n.title,
        "body": n.body,
        "tag": tag,
        "url": url,
        "session_id": n.session_id,
        "silent": delivery.silent,
        "urgent": delivery.priority >= NotifyPriority::High,
        "priority": delivery.priority.as_str(),
        "require_interaction": delivery.priority == NotifyPriority::Urgent,
        "actions": actions,
        "ts": Utc::now().timestamp_millis(),
    })
}

/// Redacts an `ntfy` URL for logs and status output: keeps only scheme, host and
/// port. The topic (path), query and any embedded credentials are secrets, since
/// anyone who knows the topic can read or publish notifications.
pub fn redact_ntfy_url(url: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return "<invalid ntfy URL>".to_owned();
    };
    let host = parsed.host_str().unwrap_or("?");
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let has_secret_part = !parsed.path().trim_matches('/').is_empty()
        || parsed.query().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some();
    let suffix = if has_secret_part { "/<redacted>" } else { "" };
    format!("{}://{host}{port}{suffix}", parsed.scheme())
}

/// Escapes an arbitrary string for safe embedding inside an AppleScript double-quoted literal.
pub fn escape_applescript(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' | '\n' | '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn sanitize_header_value(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            '\r' | '\n' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(target_os = "macos")]
async fn send_desktop_notification(title: &str, body: &str) {
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        escape_applescript(body),
        escape_applescript(title)
    );
    let mut cmd = Command::new("osascript");
    cmd.arg("-e").arg(script).kill_on_drop(true);
    match timeout(NOTIFY_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            debug!("sent macOS desktop notification");
        }
        Ok(Ok(out)) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            debug!(
                stderr = stderr.trim(),
                "osascript desktop notification exited non-zero"
            );
        }
        Ok(Err(err)) => {
            debug!(error = %err, "failed executing osascript");
        }
        Err(_) => {
            debug!("osascript desktop notification timed out");
        }
    }
}

#[cfg(target_os = "linux")]
async fn send_desktop_notification(title: &str, body: &str) {
    let mut cmd = Command::new("notify-send");
    cmd.arg(title).arg(body).kill_on_drop(true);
    match timeout(NOTIFY_TIMEOUT, cmd.output()).await {
        Ok(Ok(_)) => debug!("sent Linux notify-send notification"),
        Ok(Err(err)) => debug!(error = %err, "notify-send unavailable"),
        Err(_) => debug!("notify-send timed out"),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn send_desktop_notification(_title: &str, _body: &str) {}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    #[test]
    fn applescript_escaping_neutralizes_quotes_backslashes_and_newlines() {
        let raw = "Hello \"world\" \\ line2\nline3\r\t\x07";
        let escaped = escape_applescript(raw);
        assert_eq!(escaped, "Hello \\\"world\\\" \\\\ line2 line3  ");
        assert!(!escaped.contains('\n'));
        assert!(!escaped.contains('\r'));
    }

    #[tokio::test]
    async fn ntfy_notification_posts_body_and_title_header() {
        let (tx, rx) = oneshot::channel::<(String, String)>();
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));

        let app = Router::new().route(
            "/topic",
            post({
                let tx = Arc::clone(&tx);
                move |headers: HeaderMap, body: String| {
                    let tx = Arc::clone(&tx);
                    async move {
                        let title = headers
                            .get("Title")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send((title, body));
                        }
                        "ok"
                    }
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::builder()
            .timeout(NOTIFY_TIMEOUT)
            .no_proxy()
            .build()
            .unwrap();
        let notifier = Notifier::with_client(
            NotificationConfig {
                desktop: false,
                ntfy_url: Some(format!("http://{addr}/topic")),
                ntfy_token_env: None,
                ..NotificationConfig::default()
            },
            client,
        );
        notifier.notify("Hespa Alert", "Build finished with 0 warnings");

        let (title, body) = tokio::time::timeout(Duration::from_secs(3), rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(title, "Hespa Alert");
        assert_eq!(body, "Build finished with 0 warnings");

        server.abort();
    }

    #[test]
    fn ntfy_url_is_redacted_for_logs() {
        assert_eq!(
            redact_ntfy_url("https://ntfy.sh/my-secret-topic-123"),
            "https://ntfy.sh/<redacted>"
        );
        assert_eq!(
            redact_ntfy_url("https://user:pw@push.example.org:8443/alerts?auth=abc"),
            "https://push.example.org:8443/<redacted>"
        );
        assert_eq!(redact_ntfy_url("https://ntfy.sh/"), "https://ntfy.sh");
        assert_eq!(redact_ntfy_url("not a url"), "<invalid ntfy URL>");
        assert!(!redact_ntfy_url("http://10.0.0.2/secret-topic").contains("secret-topic"));
    }
}

#[cfg(test)]
mod event_tests {
    use super::*;

    fn loud() -> Delivery {
        Delivery {
            priority: NotifyPriority::High,
            silent: false,
            desktop: true,
            hold: false,
        }
    }

    #[test]
    fn ntfy_headers_carry_priority_click_and_action_buttons() {
        let sid = Uuid::nil();
        let n = Notification::new(
            NotifyKind::Permission,
            "Hespa Permission (coder)",
            "Bash: ls",
        )
        .prompt(sid, "req-1");
        let tokens = ActionTokens {
            allow: "a1.allow.sig".to_owned(),
            deny: "a1.deny.sig".to_owned(),
        };
        let headers = build_ntfy_headers(
            &n,
            loud(),
            Some("https://box.example-tailnet.ts.net/"),
            Some(&tokens),
        );
        let get = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("Title"), Some("Hespa Permission (coder)"));
        assert_eq!(get("Priority"), Some("4"));
        assert_eq!(get("Tags"), Some("exclamation,lock"));
        let open = format!("https://box.example-tailnet.ts.net/?session={sid}");
        assert_eq!(get("Click"), Some(open.as_str()));
        assert_eq!(
            get("Actions"),
            Some(
                format!(
                    "http, Allow, https://box.example-tailnet.ts.net/push/action/a1.allow.sig, method=POST, clear=true; \
                     http, Deny, https://box.example-tailnet.ts.net/push/action/a1.deny.sig, method=POST, clear=true; \
                     view, Open, {open}"
                )
                .as_str()
            )
        );
    }

    #[test]
    fn ntfy_headers_without_base_url_or_actions_stay_minimal_and_sanitized() {
        let n = Notification::new(NotifyKind::TurnFinished, "Done\r\nInjected: x", "ok");
        let headers = build_ntfy_headers(
            &n,
            Delivery {
                priority: NotifyPriority::Min,
                silent: true,
                desktop: false,
                hold: false,
            },
            None,
            None,
        );
        assert_eq!(headers.len(), 3);
        assert_eq!(headers[0], ("Title", "Done  Injected: x".to_owned()));
        assert_eq!(headers[1], ("Priority", "1".to_owned()));
        // Without tokens only the Open action is offered.
        let n = Notification::new(NotifyKind::Question, "Q", "Which?").session(Uuid::nil());
        let headers = build_ntfy_headers(&n, loud(), Some("http://10.0.0.2:7420"), None);
        let actions = headers.iter().find(|(k, _)| *k == "Actions").unwrap();
        assert!(
            actions
                .1
                .starts_with("view, Open, http://10.0.0.2:7420/?session=")
        );
    }

    #[test]
    fn web_push_payload_has_actions_only_for_permission_prompts() {
        let sid = Uuid::new_v4();
        let tokens = ActionTokens {
            allow: "a1.x.y".to_owned(),
            deny: "a1.z.w".to_owned(),
        };
        let n = Notification::new(NotifyKind::Permission, "Perm", "Bash: ls").prompt(sid, "r1");
        let p = build_web_push_payload(&n, loud(), Some(&tokens));
        assert_eq!(p["kind"], "permission");
        assert_eq!(p["url"], format!("/?session={sid}"));
        assert_eq!(p["urgent"], true);
        assert_eq!(p["silent"], false);
        assert_eq!(p["actions"][0]["action"], "allow");
        assert_eq!(p["actions"][0]["token"], "a1.x.y");
        assert_eq!(p["actions"][1]["action"], "deny");
        assert!(p["tag"].as_str().unwrap().starts_with("prompt-"));

        let quiet = Notification::new(NotifyKind::Inbox, "Inbox", "new item");
        let p = build_web_push_payload(
            &quiet,
            Delivery {
                priority: NotifyPriority::Min,
                silent: true,
                desktop: false,
                hold: false,
            },
            None,
        );
        assert_eq!(p["silent"], true);
        assert_eq!(p["url"], "/");
        assert!(p["actions"].as_array().unwrap().is_empty());
        assert!(serde_json::to_vec(&p).unwrap().len() < push::MAX_PAYLOAD_BYTES);
    }

    #[test]
    fn long_bodies_are_truncated_for_push_payloads() {
        let n = Notification::new(NotifyKind::Failure, "x", "é".repeat(5000));
        assert_eq!(n.body.chars().count(), MAX_BODY_CHARS + 1);
    }

    #[test]
    fn quiet_hours_summary_lists_held_titles() {
        assert!(summarize_held(&[], 0).is_none());
        let sid = Uuid::new_v4();
        let held: Vec<Held> = (0..10)
            .map(|i| Held {
                held_at: Utc::now(),
                title: format!("Item {i}"),
                priority: if i == 3 {
                    NotifyPriority::Urgent
                } else {
                    NotifyPriority::Low
                },
                session_id: Some(sid),
            })
            .collect();
        let n = summarize_held(&held, 2).unwrap();
        assert_eq!(n.title, "Hespa: 12 notifications during quiet hours");
        assert!(n.body.starts_with("• Item 0\n• Item 1"));
        assert!(n.body.ends_with("+4 more"));
        // Capped at high so the summary itself never shouts.
        assert_eq!(n.priority, Some(NotifyPriority::High));
        assert_eq!(n.session_id, Some(sid));
    }

    /// Quiet hours from one hour ago to one hour from now (UTC).
    fn quiet_now_config() -> NotificationConfig {
        let mut cfg = NotificationConfig {
            desktop: false,
            web_push: false,
            ..NotificationConfig::default()
        };
        let minute = quiet::minute_of_day(Utc::now(), Some("UTC"));
        let start = (minute + 1440 - 60) % 1440;
        let end = (minute + 60) % 1440;
        cfg.quiet_hours = Some(format!(
            "{:02}:{:02}-{:02}:{:02}",
            start / 60,
            start % 60,
            end / 60,
            end % 60
        ));
        cfg.timezone = Some("UTC".to_owned());
        cfg
    }

    #[tokio::test]
    async fn held_notifications_flush_once_quiet_hours_end() {
        let notifier = Notifier::new(quiet_now_config());
        let now = Utc::now();
        let sent = notifier
            .deliver_event(&Notification::new(NotifyKind::Inbox, "A", "a"))
            .await;
        assert_eq!(sent, vec!["held".to_owned()]);
        let urgent = notifier
            .deliver_event(
                &Notification::new(NotifyKind::Inbox, "B", "b")
                    .with_priority(NotifyPriority::Urgent),
            )
            .await;
        assert!(
            urgent.is_empty(),
            "urgent is delivered now (no channel configured)"
        );
        assert_eq!(notifier.held_count(), 1);

        // Still quiet: nothing is flushed.
        assert_eq!(notifier.flush_held_if_due(now).await, HeldFlush::Waiting);
        assert_eq!(notifier.held_count(), 1);
        // Two hours later the window is over.
        let later = now + chrono::Duration::hours(2);
        let HeldFlush::Done(Some(summary)) = notifier.flush_held_if_due(later).await else {
            panic!("expected a summary");
        };
        assert_eq!(summary.title, "Hespa: 1 notification during quiet hours");
        assert_eq!(notifier.held_count(), 0);
        assert_eq!(
            notifier.flush_held_if_due(later).await,
            HeldFlush::Done(None)
        );
    }

    /// Accepts one HTTP request on loopback and returns its raw text.
    async fn capture_one_request(listener: tokio::net::TcpListener) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = sock.read(&mut chunk).await.unwrap();
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf);
            if let Some(head_end) = text.find("\r\n\r\n") {
                let len = text[..head_end]
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if buf.len() >= head_end + 4 + len {
                    break;
                }
            }
            if n == 0 {
                break;
            }
        }
        sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}")
            .await
            .unwrap();
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[tokio::test]
    async fn held_notifications_and_escalations_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut cfg = quiet_now_config();
        cfg.ntfy_url = Some(format!(
            "http://{}/hespa-test",
            listener.local_addr().unwrap()
        ));
        cfg.ntfy_actions = false;

        // Before the restart: one held notification and one escalating item.
        {
            let notifier = Notifier::new(cfg.clone()).with_state_dir(dir.path());
            let sent = notifier
                .deliver_event(&Notification::new(
                    NotifyKind::Inbox,
                    "Nightly report",
                    "ok",
                ))
                .await;
            assert_eq!(sent, vec!["held".to_owned()]);
            notifier.update_escalations(|m| {
                m.insert(
                    "question:1".to_owned(),
                    Escalation {
                        last_sent: Utc::now(),
                        retries: 1,
                    },
                );
            });
        }
        assert!(dir.path().join(STATE_FILE).is_file());

        // After the restart (e.g. an auto-update): both are still there …
        let notifier = Notifier::new(cfg.clone()).with_state_dir(dir.path());
        assert_eq!(notifier.held_count(), 1);
        assert_eq!(notifier.escalating_count(), 1);
        notifier.update_escalations(|m| assert_eq!(m["question:1"].retries, 1));

        // … and the summary is delivered once quiet hours end.
        let capture = tokio::spawn(capture_one_request(listener));
        let later = Utc::now() + chrono::Duration::hours(2);
        let HeldFlush::Done(Some(summary)) = notifier.flush_held_if_due(later).await else {
            panic!("expected a summary after the restart");
        };
        assert!(summary.body.contains("Nightly report"));
        let request = tokio::time::timeout(Duration::from_secs(10), capture)
            .await
            .unwrap()
            .unwrap();
        assert!(request.contains("POST /hespa-test"));
        assert!(request.contains("1 notification during quiet hours"));
        assert!(request.contains("Nightly report"));

        // The delivered summary is gone from disk; a third start holds nothing.
        let again = Notifier::new(cfg).with_state_dir(dir.path());
        assert_eq!(again.held_count(), 0);
        assert_eq!(again.escalating_count(), 1);
    }

    #[test]
    fn stale_state_entries_are_dropped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let old = Utc::now() - chrono::Duration::hours(25);
        let fresh = Utc::now() - chrono::Duration::hours(1);
        let state = json!({
            "held": [
                { "title": "old", "priority": "default", "held_at": old },
                { "title": "fresh", "priority": "high", "held_at": fresh }
            ],
            "overflow": 0,
            "escalations": {
                "a": { "last_sent": old, "retries": 1 },
                "b": { "last_sent": fresh, "retries": 0 }
            }
        });
        std::fs::write(dir.path().join(STATE_FILE), state.to_string()).unwrap();
        let notifier = Notifier::default().with_state_dir(dir.path());
        assert_eq!(notifier.held_count(), 1);
        assert_eq!(notifier.escalating_count(), 1);

        // A corrupt file is ignored, not fatal.
        std::fs::write(dir.path().join(STATE_FILE), b"{not json").unwrap();
        assert_eq!(
            Notifier::default().with_state_dir(dir.path()).held_count(),
            0
        );
    }
}
