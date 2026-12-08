//! Native desktop (macOS Notification Center / Linux `notify-send`) and
//! optional `ntfy` push notifications.
//!
//! All notifications are dispatched asynchronously in background tasks so they
//! never block engine turns or WebSocket frame handling.

use std::sync::Arc;
use std::time::Duration;

use hespa_proto::NotificationConfig;
use tokio::process::Command;
use tokio::sync::RwLock;
use tokio::time::timeout;
use tracing::{debug, warn};

const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY_CHARS: usize = 240;

/// Non-blocking desktop & phone push notifier.
#[derive(Debug, Clone)]
pub struct Notifier {
    config: Arc<RwLock<NotificationConfig>>,
    client: reqwest::Client,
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
        }
    }

    pub async fn set_config(&self, config: NotificationConfig) {
        *self.config.write().await = config;
    }

    pub async fn config(&self) -> NotificationConfig {
        self.config.read().await.clone()
    }

    /// Fires a notification asynchronously without blocking the caller.
    /// Safe to invoke even outside an active Tokio runtime (no-ops cleanly).
    pub fn notify(&self, title: &str, body: &str) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        let title = title.trim().to_owned();
        let body = truncate_chars(body.trim(), MAX_BODY_CHARS);
        handle.spawn(async move {
            this.deliver(&title, &body).await;
        });
    }

    /// Delivers a notification according to the current configuration.
    pub async fn deliver(&self, title: &str, body: &str) {
        let cfg = self.config.read().await.clone();

        if cfg.desktop {
            send_desktop_notification(title, body).await;
        }

        if let Some(url) = cfg
            .ntfy_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.send_ntfy(url, cfg.ntfy_token_env.as_deref(), title, body)
                .await;
        }
    }

    async fn send_ntfy(&self, url: &str, token_env: Option<&str>, title: &str, body: &str) {
        let mut req = self
            .client
            .post(url)
            .header("Title", sanitize_header_value(title))
            .body(body.to_owned());

        if let Some(env_name) = token_env.map(str::trim).filter(|s| !s.is_empty())
            && let Ok(token) = std::env::var(env_name)
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                req = req.bearer_auth(trimmed);
            }
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                debug!(%url, "sent ntfy push notification");
            }
            Ok(resp) => {
                warn!(%url, status = %resp.status(), "ntfy push notification returned non-2xx");
            }
            Err(err) => {
                warn!(%url, error = %err, "failed sending ntfy push notification");
            }
        }
    }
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
}
