//! Native desktop (macOS Notification Center / Linux `notify-send`), optional `ntfy`
//! and Web Push notifications.
//!
//! All notifications are dispatched asynchronously in background tasks so they
//! never block engine turns or WebSocket frame handling. Each notification has a
//! [`NotifyKind`] that decides its priority, whether it gets through quiet hours, and
//! whether it carries Allow/Deny actions (permission prompts).

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use hespa_proto::{NotificationConfig, NotifyKind, NotifyPriority};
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
}

impl Notification {
    pub fn new(kind: NotifyKind, title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into().trim().to_owned(),
            body: truncate_chars(body.into().trim(), MAX_BODY_CHARS),
            session_id: None,
            request_id: None,
        }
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

/// Non-blocking desktop & phone push notifier.
#[derive(Debug, Clone)]
pub struct Notifier {
    config: Arc<RwLock<NotificationConfig>>,
    client: reqwest::Client,
    remote: Option<Arc<RemoteAccess>>,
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
        }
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
        let delivery = quiet::delivery_for(&cfg, n.kind, Utc::now());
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

    /// Delivers `n` to every configured channel; returns the channels it was handed to.
    pub async fn deliver_event(&self, n: &Notification) -> Vec<String> {
        let cfg = self.config.read().await.clone();
        let delivery = quiet::delivery_for(&cfg, n.kind, Utc::now());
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
                .send_web_push(remote, &cfg, n, delivery, tokens.as_ref())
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
    let mut headers = vec![
        ("Title", sanitize_header_value(&n.title)),
        ("Priority", delivery.priority.ntfy_level().to_string()),
        ("Tags", ntfy_tag(n.kind).to_owned()),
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
        assert_eq!(get("Tags"), Some("lock"));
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
}
