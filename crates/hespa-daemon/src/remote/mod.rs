//! Remote access for phones and other browsers: Web PWA device sessions (cookie login),
//! one-time QR pairing codes, Web Push, notification action tokens and quiet hours.
//!
//! State lives in `<data_dir>/remote/` (owner-only): `web_sessions.json` (hashed session
//! secrets), `push_subscriptions.json`, `vapid.pk8` (VAPID private key) and `action.key`
//! (HMAC key for notification actions). Pairing codes are kept in memory only.

pub mod action;
pub mod http;
#[cfg(test)]
mod http_tests;
pub mod pairing;
pub mod push;
pub mod quiet;
pub mod reach;
pub mod sessions;

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, header};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hespa_proto::{
    NotificationConfig, NotifyKind, PairingInfo, RemoteConfig, RemoteNotifyStatus, WebSessionInfo,
    WebSessionOrigin,
};
use tokio::sync::broadcast;
use tracing::warn;
use uuid::Uuid;

use self::action::{ActionClaims, ActionDecision, ActionSigner, ActionTokenError};
use self::pairing::{PairingError, PairingStore};
use self::push::{PushError, StoredSubscription, SubscriptionStore, VapidKey};
use self::reach::Reachable;
use self::sessions::{SESSION_COOKIE, ValidSession, WebSessionStore};

/// How long a detected reachable URL is reused before `tailscale` is asked again.
const REACH_CACHE_TTL: Duration = Duration::from_secs(300);

/// Fills an array with CSPRNG bytes (`ring::rand::SystemRandom`). Falls back to UUIDv4
/// entropy if the system RNG is unavailable.
pub(crate) fn random_bytes<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut out = [0u8; N];
    if ring::rand::SystemRandom::new().fill(&mut out).is_err() {
        for chunk in out.chunks_mut(16) {
            let id = Uuid::new_v4();
            let bytes = id.as_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
    out
}

pub(crate) fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn b64url_decode(text: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim().trim_end_matches('=');
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(trimmed)
        .ok()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut acc, b| {
        let _ = write!(acc, "{b:02x}");
        acc
    })
}

/// QR code modules for `text` (rows of `'1'` dark / `'0'` light, no quiet zone).
pub fn qr_rows(text: &str) -> Vec<String> {
    let Ok(code) = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M) else {
        return Vec::new();
    };
    let width = code.width();
    code.to_colors()
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' })
                .collect()
        })
        .collect()
}

/// `Set-Cookie` value for a new or refreshed session cookie.
pub fn session_cookie(value: &str, secure: bool, max_age_days: u32) -> String {
    let max_age = u64::from(max_age_days.clamp(1, 365)) * 86_400;
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Strict{secure}"
    )
}

/// `Set-Cookie` value that deletes the session cookie.
pub fn clear_session_cookie(secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{secure}")
}

/// Value of the `hespa_session` cookie, if present.
pub fn session_cookie_value(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|h| h.split(';'))
        .find_map(|part| {
            part.trim()
                .strip_prefix(SESSION_COOKIE)
                .and_then(|rest| rest.strip_prefix('='))
                .map(|v| v.trim().trim_matches('"').to_owned())
        })
        .filter(|v| !v.is_empty())
}

/// Remote access state owned by the daemon.
pub struct RemoteAccess {
    sessions: WebSessionStore,
    pairing: PairingStore,
    subscriptions: SubscriptionStore,
    vapid: Option<VapidKey>,
    actions: ActionSigner,
    config: std::sync::RwLock<RemoteConfig>,
    listen: std::sync::RwLock<Option<SocketAddr>>,
    reach_cache: tokio::sync::Mutex<Option<(Instant, Reachable)>>,
    /// `--demo` / `--replay`: report [`reach::demo`] instead of probing the network.
    demo: std::sync::atomic::AtomicBool,
    revoked_tx: broadcast::Sender<String>,
}

impl std::fmt::Debug for RemoteAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteAccess").finish_non_exhaustive()
    }
}

impl RemoteAccess {
    /// Opens (or creates) the remote-access state under `<data_dir>/remote/`.
    pub fn open(data_dir: &Path) -> Self {
        let dir = data_dir.join("remote");
        if let Err(err) = hespa_engine::secure_file::create_private_dir_all(&dir) {
            warn!(error = %err, dir = %dir.display(), "failed creating remote-access directory");
        }
        let vapid = match VapidKey::load_or_create(&dir.join("vapid.pk8")) {
            Ok(key) => Some(key),
            Err(err) => {
                warn!(error = %err, "Web Push disabled: VAPID key unavailable");
                None
            }
        };
        let (revoked_tx, _) = broadcast::channel(16);
        Self {
            sessions: WebSessionStore::open(&dir.join("web_sessions.json")),
            pairing: PairingStore::default(),
            subscriptions: SubscriptionStore::open(&dir.join("push_subscriptions.json")),
            vapid,
            actions: ActionSigner::load_or_create(&dir.join("action.key")),
            config: std::sync::RwLock::new(RemoteConfig::default()),
            listen: std::sync::RwLock::new(None),
            reach_cache: tokio::sync::Mutex::new(None),
            demo: std::sync::atomic::AtomicBool::new(false),
            revoked_tx,
        }
    }

    pub fn set_config(&self, config: RemoteConfig) {
        if let Ok(mut guard) = self.config.write() {
            *guard = config;
        }
        if let Ok(mut cache) = self.reach_cache.try_lock() {
            *cache = None;
        }
    }

    pub fn config(&self) -> RemoteConfig {
        self.config.read().map(|c| c.clone()).unwrap_or_default()
    }

    /// Demo and replay daemons never run `tailscale` or look up the LAN address: the
    /// reachable URL (pairing dialog, notification links) is a fixed example instead.
    pub fn set_demo(&self, demo: bool) {
        self.demo.store(demo, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut cache) = self.reach_cache.try_lock() {
            *cache = None;
        }
    }

    pub fn set_listen_addr(&self, addr: SocketAddr) {
        if let Ok(mut guard) = self.listen.write() {
            *guard = Some(addr);
        }
    }

    fn listen_addr(&self) -> Option<SocketAddr> {
        self.listen.read().ok().and_then(|g| *g)
    }

    fn ttl_days(&self) -> u32 {
        self.config().session_days
    }

    // -- sessions ----------------------------------------------------------

    /// Creates a device session; returns the cookie value and public session data.
    pub fn create_session(
        &self,
        origin: WebSessionOrigin,
        user_agent: Option<&str>,
    ) -> (String, ValidSession) {
        self.sessions
            .create(origin, user_agent, self.ttl_days(), Utc::now())
    }

    /// Validates the `hespa_session` cookie of a request.
    pub fn session_from_headers(&self, headers: &HeaderMap) -> Option<ValidSession> {
        let cookie = session_cookie_value(headers)?;
        self.sessions.validate(&cookie, self.ttl_days(), Utc::now())
    }

    /// Whether a session (by public id) is still signed in.
    pub fn session_active(&self, id: &str) -> bool {
        self.sessions.is_active(id, Utc::now())
    }

    /// Signs out a session (or `"all"`), dropping its push subscriptions and closing its
    /// open WebSocket connections. Returns the removed ids.
    pub fn revoke(&self, id: &str) -> Vec<String> {
        let removed = self.sessions.revoke(id);
        if !removed.is_empty() {
            self.subscriptions.remove_for_sessions(&removed);
            for id in &removed {
                let _ = self.revoked_tx.send(id.clone());
            }
        }
        removed
    }

    /// Notified with the public id of every revoked session.
    pub fn subscribe_revocations(&self) -> broadcast::Receiver<String> {
        self.revoked_tx.subscribe()
    }

    pub fn session_ttl_days(&self) -> u32 {
        self.ttl_days()
    }

    /// Signed-in devices with their push subscription counts.
    pub fn list_sessions(&self) -> Vec<WebSessionInfo> {
        self.sessions
            .list(Utc::now())
            .into_iter()
            .map(|mut s| {
                s.push_subscriptions = self.subscriptions.count_for_session(&s.id);
                s
            })
            .collect()
    }

    // -- reachability & pairing ---------------------------------------------

    /// Best URL for other devices (cached for a few minutes).
    pub async fn reachable(&self, refresh: bool) -> Reachable {
        let mut cache = self.reach_cache.lock().await;
        if !refresh
            && let Some((at, cached)) = cache.as_ref()
            && at.elapsed() < REACH_CACHE_TTL
        {
            return cached.clone();
        }
        let detected = if self.demo.load(std::sync::atomic::Ordering::Relaxed) {
            reach::demo(self.listen_addr())
        } else {
            let cfg = self.config();
            reach::detect(cfg.public_url.as_deref(), self.listen_addr()).await
        };
        *cache = Some((Instant::now(), detected.clone()));
        detected
    }

    /// Cached base URL for links in notifications (never blocks on detection).
    pub fn cached_base_url(&self) -> Option<String> {
        let cfg = self.config();
        if let Some(url) = cfg
            .public_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(url.trim_end_matches('/').to_owned());
        }
        self.reach_cache
            .try_lock()
            .ok()
            .and_then(|c| c.as_ref().map(|(_, r)| r.clone()))
            .filter(|r| r.source != hespa_proto::ReachableUrlSource::Loopback)
            .map(|r| r.base_url)
    }

    /// Creates a one-time pairing code with its URL and QR code.
    pub async fn create_pairing(&self, ttl_secs: Option<u64>) -> PairingInfo {
        let reach = self.reachable(true).await;
        let (code, expires_at) = self.pairing.create(ttl_secs, Utc::now());
        let url = format!("{}/?pair={code}", reach.base_url);
        PairingInfo {
            qr: qr_rows(&url),
            code,
            url,
            base_url: reach.base_url,
            source: reach.source,
            expires_at,
            warnings: reach.warnings,
        }
    }

    pub fn redeem_pairing(&self, code: &str) -> Result<(), PairingError> {
        self.pairing.redeem(code, Utc::now())
    }

    // -- push ------------------------------------------------------------------

    /// VAPID public key (base64url) for `PushManager.subscribe`.
    pub fn vapid_public_key(&self) -> Option<String> {
        self.vapid.as_ref().map(VapidKey::public_key_b64url)
    }

    pub fn add_subscription(
        &self,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        web_session_id: Option<String>,
    ) -> Result<(), PushError> {
        let sub = StoredSubscription::new(endpoint, p256dh, auth, web_session_id, Utc::now())?;
        self.subscriptions.upsert(sub);
        Ok(())
    }

    pub fn remove_subscription(&self, endpoint: &str) -> bool {
        self.subscriptions.remove_endpoint(endpoint)
    }

    pub fn push_subscriptions(&self) -> Vec<StoredSubscription> {
        self.subscriptions.all()
    }

    pub fn push_subscription_count(&self) -> usize {
        self.subscriptions.len()
    }

    pub fn vapid(&self) -> Option<&VapidKey> {
        self.vapid.as_ref()
    }

    // -- notification actions ---------------------------------------------------

    pub fn issue_action(
        &self,
        session_id: Uuid,
        request_id: &str,
        decision: ActionDecision,
    ) -> String {
        self.actions
            .issue(session_id, request_id, decision, Utc::now())
    }

    pub fn redeem_action(&self, token: &str) -> Result<ActionClaims, ActionTokenError> {
        self.actions.redeem(token, Utc::now())
    }

    /// Notification status for device settings.
    pub fn notify_status(
        &self,
        cfg: &NotificationConfig,
        now: DateTime<Utc>,
    ) -> RemoteNotifyStatus {
        RemoteNotifyStatus {
            web_push: cfg.web_push && self.vapid.is_some(),
            push_subscriptions: u32::try_from(self.subscriptions.len()).unwrap_or(u32::MAX),
            ntfy: cfg
                .ntfy_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty()),
            quiet_hours: cfg
                .quiet_hours
                .clone()
                .filter(|q| quiet::QuietHours::parse(q).is_ok()),
            quiet_now: quiet::is_quiet(cfg, now),
            base_url: self.cached_base_url(),
            timezone: cfg.timezone.clone().filter(|t| !t.trim().is_empty()),
            quiet_hours_mode: cfg.quiet_hours_mode,
            urgent_bypasses_quiet_hours: cfg.urgent_bypasses_quiet_hours,
            quiet_hours_bypass: cfg.quiet_hours_bypass.clone(),
            held: 0,
            priorities: NotifyKind::ALL
                .iter()
                .map(|k| (*k, cfg.priority_for(*k)))
                .collect(),
            escalation: cfg.escalation,
            escalating: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn cookie_attributes_are_strict_and_http_only() {
        let c = session_cookie("hs1.abc", true, 30);
        assert_eq!(
            c,
            "hespa_session=hs1.abc; Path=/; Max-Age=2592000; HttpOnly; SameSite=Strict; Secure"
        );
        assert!(!session_cookie("hs1.abc", false, 30).contains("Secure"));
        assert!(clear_session_cookie(false).contains("Max-Age=0"));
    }

    #[test]
    fn session_cookie_is_found_among_other_cookies() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("theme=dark; hespa_session=hs1.xyz; other=1"),
        );
        assert_eq!(session_cookie_value(&headers).as_deref(), Some("hs1.xyz"));
        let mut prefixed = HeaderMap::new();
        prefixed.insert(
            header::COOKIE,
            HeaderValue::from_static("hespa_session_old=1"),
        );
        assert!(session_cookie_value(&prefixed).is_none());
    }

    #[test]
    fn qr_rows_are_square_and_binary() {
        let rows = qr_rows("http://box.example-tailnet.ts.net:7420/?pair=ABCDEFGH");
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| r.len() == rows.len()));
        assert!(rows.iter().all(|r| r.chars().all(|c| c == '0' || c == '1')));
        // Finder pattern in the top-left corner.
        assert!(rows[0].starts_with("1111111"));
    }

    #[tokio::test]
    async fn demo_mode_reports_the_example_url_without_probing() {
        let dir = tempfile::tempdir().unwrap();
        let remote = RemoteAccess::open(dir.path());
        remote.set_demo(true);
        remote.set_listen_addr("127.0.0.1:7430".parse().unwrap());
        let reach = remote.reachable(true).await;
        assert_eq!(reach, reach::demo(Some("127.0.0.1:7430".parse().unwrap())));
        let pairing = remote.create_pairing(None).await;
        assert!(
            pairing
                .url
                .starts_with("http://macbook-pro.tail-example.ts.net:7430/"),
            "{}",
            pairing.url
        );
    }

    #[tokio::test]
    async fn revoking_a_session_drops_its_push_subscriptions_and_notifies_sockets() {
        let dir = tempfile::tempdir().unwrap();
        let remote = RemoteAccess::open(dir.path());
        let (_cookie, session) = remote.create_session(WebSessionOrigin::Pairing, None);
        let rng = ring::rand::SystemRandom::new();
        let browser =
            ring::agreement::EphemeralPrivateKey::generate(&ring::agreement::ECDH_P256, &rng)
                .unwrap();
        let p256dh = b64url(browser.compute_public_key().unwrap().as_ref());
        remote
            .add_subscription(
                "https://push.example/endpoint",
                &p256dh,
                &b64url(&[7u8; 16]),
                Some(session.id.clone()),
            )
            .unwrap();
        assert_eq!(remote.list_sessions()[0].push_subscriptions, 1);
        let mut rx = remote.subscribe_revocations();
        assert_eq!(remote.revoke(&session.id), vec![session.id.clone()]);
        assert_eq!(rx.recv().await.unwrap(), session.id);
        assert_eq!(remote.push_subscription_count(), 0);
        assert!(remote.list_sessions().is_empty());
    }
}
