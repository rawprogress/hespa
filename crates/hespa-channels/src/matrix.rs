//! Matrix bridge: the plain Client-Server API (v3) over HTTPS, no SDK.
//!
//! - **Login**: an access token (`access_token_env`; the user id comes from
//!   `/account/whoami`) or `m.login.password` (`user_id` + `password_env`, device display name
//!   `device_name`). Password logins are cached in `<data_dir>/channels/matrix-session.json`
//!   (mode 0600) so restarts reuse the device; a rejected token (`M_UNKNOWN_TOKEN`) triggers a
//!   new password login on the same device, or stops the bridge (`failed`) without a password.
//! - **Receiving**: `/sync` long-polls (30 s) with an inline filter; `next_batch` is stored in
//!   `<data_dir>/channels/matrix-sync.json`. The very first sync only records the position:
//!   history is never answered. Own events, edits and `m.notice` messages (other bots) are
//!   ignored.
//! - **Rooms**: `allowed_room_ids` is the allowlist; in those rooms a non-empty
//!   `allowed_user_ids` always restricts who may act. Invites are joined automatically
//!   (`auto_join`) when the room is allowlisted or the inviter is in `allowed_user_ids`; other
//!   invites stay pending. A room outside the allowlist with exactly two joined members (the
//!   server's count, or `/joined_members`) gets a pairing code (the room id is the pairing
//!   id), and the user who asked is pinned to it (`<data_dir>/channels/matrix-dm-pins.json`):
//!   after approval only that user may act there; anyone else's messages are dropped.
//! - **Encryption**: end-to-end encrypted rooms are not supported. The bridge answers the
//!   first encrypted event of a room once with a short notice and otherwise ignores it.
//! - **Media**: `m.image` / `m.file` / `m.video` become attachments, `m.audio` (voice) is
//!   transcribed with the shared `[voice]` settings. Downloads use the
//!   authenticated media API (`/_matrix/client/v1/media/download`) with a fallback to
//!   `/_matrix/media/v3/download`. Deliverables are uploaded (`/_matrix/media/v3/upload`) and
//!   sent as `m.image` / `m.file`.
//! - **Sending**: `m.room.message` (`m.text`) with a Markdown-rendered HTML `formatted_body`;
//!   rate limits (`M_LIMIT_EXCEEDED`, HTTP 429 `retry_after_ms`) are retried and then surface
//!   as [`ChannelError::RateLimited`] so the durable outbound queue honors them.
//!
//! **mautrix bridges** (WhatsApp, Signal, Telegram, ...) work like any other unencrypted room:
//! bridged contacts appear as puppet users such as `@whatsapp_4915112345678:example.org`, so
//! `allowed_room_ids` (the portal room) and `allowed_user_ids` (the puppet MXIDs) apply as
//! usual. Portal rooms must not use end-to-end encryption.
//!
//! Everything platform-neutral (daemon connection, routing, prompts, commands, Inbox, retry
//! queue, status) lives in [`crate::chat_core`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use hespa_proto::{ChannelKind, ChannelState, MatrixConfig};
use pulldown_cmark::{Event, Options, Parser};
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::chat_core::{
    self, ChatTransport, CoreConfig, CoreHandle, InboundMedia, InboundMessage, MediaKind,
    OutboundFile, OutboundMessage, TextStyle, TransportCaps, channels_dir, write_private_file,
};
use crate::common::{
    MAX_INBOUND_ATTACHMENT_BYTES, MAX_RATE_LIMIT_ATTEMPTS, clamp_retry_after_secs,
    contains_mention, format_bytes, inbound_attachment_dest, strip_leading_mention,
};
use crate::{BridgeOptions, ChannelError, MatrixSecrets};

/// Long-poll timeout of `/sync`.
const SYNC_TIMEOUT_MS: u64 = 30_000;

/// HTTP timeout per request (longer than the sync long-poll).
const HTTP_TIMEOUT: Duration = Duration::from_secs(90);

/// Characters per message (events are capped at 64 KiB including the HTML body).
pub const MATRIX_CHUNK_LIMIT: usize = 12_000;

/// Upload ceiling for deliverables (servers may enforce a lower `m.upload.size`; a refused
/// upload falls back to a text notice).
pub const MATRIX_MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;

/// Backoff ladder for login and sync errors (seconds).
const SYNC_BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];

/// Timeline events older than this (e.g. after a long outage) are not answered.
const MAX_EVENT_AGE_MS: i64 = 24 * 60 * 60 * 1000;

/// Maximum timeline events requested per room and sync.
const TIMELINE_LIMIT: u32 = 50;

const E2EE_NOTICE: &str = "End-to-end encrypted rooms are not supported by the Hespa bridge. \
     Please talk to Hespa in a room without encryption.";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// ============================================================================
// HTTP client
// ============================================================================

/// Minimal Client-Server API client (access token kept out of `Debug`).
struct MatrixApi {
    http: reqwest::Client,
    base: Url,
    token: RwLock<Option<String>>,
}

impl std::fmt::Debug for MatrixApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MatrixApi")
            .field("base", &self.base.as_str())
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Response of a successful call: JSON body (or `Null`).
type ApiResult = Result<Value, ChannelError>;

fn api_error(status: StatusCode, body: &Value, retry_header: Option<f64>) -> ChannelError {
    let errcode = body
        .get("errcode")
        .and_then(Value::as_str)
        .map_or_else(|| format!("HTTP_{}", status.as_u16()), str::to_owned);
    let description = body.get("error").and_then(Value::as_str).map_or_else(
        || {
            status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_owned()
        },
        str::to_owned,
    );
    if status == StatusCode::TOO_MANY_REQUESTS || errcode == "M_LIMIT_EXCEEDED" {
        let retry_after_secs = body
            .get("retry_after_ms")
            .and_then(Value::as_f64)
            .map(|ms| ms / 1000.0)
            .or(retry_header);
        return ChannelError::RateLimited {
            service: "Matrix",
            description: format!("{errcode}: {description}"),
            retry_after_secs,
        };
    }
    ChannelError::MatrixApi {
        errcode,
        description,
    }
}

fn errcode_of(err: &ChannelError) -> Option<&str> {
    match err {
        ChannelError::MatrixApi { errcode, .. } => Some(errcode.as_str()),
        _ => None,
    }
}

fn is_unknown_token(err: &ChannelError) -> bool {
    matches!(errcode_of(err), Some("M_UNKNOWN_TOKEN" | "M_MISSING_TOKEN"))
}

/// Errors that retrying cannot fix: the bridge stops as `failed`.
fn is_fatal(err: &ChannelError) -> bool {
    matches!(err, ChannelError::Config(_))
        || matches!(
            errcode_of(err),
            Some(
                "M_FORBIDDEN"
                    | "M_UNKNOWN_TOKEN"
                    | "M_MISSING_TOKEN"
                    | "M_USER_DEACTIVATED"
                    | "M_INVALID_USERNAME"
            )
        )
}

impl MatrixApi {
    fn new(homeserver_url: &str) -> Result<Self, ChannelError> {
        let raw = homeserver_url.trim();
        let base = Url::parse(raw).map_err(|e| {
            ChannelError::Config(format!("invalid matrix homeserver_url `{raw}`: {e}"))
        })?;
        if !matches!(base.scheme(), "http" | "https") || base.cannot_be_a_base() {
            return Err(ChannelError::Config(format!(
                "matrix homeserver_url must be an http(s) URL, got `{raw}`"
            )));
        }
        // The access token and password travel with every request: plain HTTP only for a
        // homeserver on this machine (tests, a local reverse proxy).
        if base.scheme() == "http"
            && !base
                .host_str()
                .is_some_and(crate::email::net::is_loopback_host)
        {
            return Err(ChannelError::Config(format!(
                "matrix homeserver_url `{raw}` uses plain http://, which would send the access \
                 token and password unencrypted; use https:// (http:// is only allowed for \
                 localhost, 127.0.0.0/8 and ::1)"
            )));
        }
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .user_agent(concat!("hespa/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| ChannelError::Http(e.to_string()))?;
        Ok(Self {
            http,
            base,
            token: RwLock::new(None),
        })
    }

    fn set_token(&self, token: Option<String>) {
        let mut guard = self
            .token
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = token;
    }

    fn token(&self) -> Option<String> {
        self.token
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `base` + percent-encoded path segments.
    fn url(&self, segments: &[&str]) -> Result<Url, ChannelError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| {
                ChannelError::Config("matrix homeserver_url cannot be a base".to_owned())
            })?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    async fn send_once(
        &self,
        method: Method,
        url: Url,
        body: Option<&Value>,
        raw: Option<(&str, Vec<u8>)>,
    ) -> Result<reqwest::Response, ChannelError> {
        let mut req = self.http.request(method, url);
        if let Some(token) = self.token() {
            req = req.bearer_auth(token);
        }
        if let Some(body) = body {
            req = req.json(body);
        }
        if let Some((content_type, bytes)) = raw {
            req = req
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(bytes);
        }
        req.send()
            .await
            .map_err(|e| ChannelError::Http(format!("matrix request failed: {e}")))
    }

    async fn check(resp: reqwest::Response) -> ApiResult {
        let status = resp.status();
        let retry_header = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<f64>().ok());
        let text = resp
            .text()
            .await
            .map_err(|e| ChannelError::Http(format!("matrix response read failed: {e}")))?;
        let body: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::Null)
        };
        if status.is_success() {
            Ok(body)
        } else {
            Err(api_error(status, &body, retry_header))
        }
    }

    /// One JSON call; rate limits are retried (bounded) before surfacing.
    async fn call(
        &self,
        method: Method,
        url: Url,
        body: Option<&Value>,
        raw: Option<(&str, &[u8])>,
    ) -> ApiResult {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let resp = self
                .send_once(
                    method.clone(),
                    url.clone(),
                    body,
                    raw.map(|(ct, b)| (ct, b.to_vec())),
                )
                .await?;
            match Self::check(resp).await {
                Err(ChannelError::RateLimited {
                    retry_after_secs, ..
                }) if attempt < MAX_RATE_LIMIT_ATTEMPTS => {
                    let wait = clamp_retry_after_secs(retry_after_secs);
                    debug!(?wait, "matrix rate limit; retrying");
                    tokio::time::sleep(wait).await;
                }
                other => return other,
            }
        }
    }

    async fn whoami(&self) -> Result<(String, Option<String>), ChannelError> {
        let url = self.url(&["_matrix", "client", "v3", "account", "whoami"])?;
        let body = self.call(Method::GET, url, None, None).await?;
        let user_id = body
            .get("user_id")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| ChannelError::Http("whoami returned no user_id".to_owned()))?
            .to_owned();
        let device_id = body
            .get("device_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok((user_id, device_id))
    }

    async fn login_password(
        &self,
        user_id: &str,
        password: &str,
        device_name: &str,
        device_id: Option<&str>,
    ) -> Result<SavedSession, ChannelError> {
        let url = self.url(&["_matrix", "client", "v3", "login"])?;
        let mut body = json!({
            "type": "m.login.password",
            "identifier": { "type": "m.id.user", "user": user_id },
            "password": password,
            "initial_device_display_name": device_name,
        });
        if let Some(device) = device_id {
            body["device_id"] = json!(device);
        }
        self.set_token(None);
        let resp = self.call(Method::POST, url, Some(&body), None).await?;
        let token = resp
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ChannelError::Http("login returned no access_token".to_owned()))?;
        Ok(SavedSession {
            homeserver_url: self.base.to_string(),
            user_id: resp
                .get("user_id")
                .and_then(Value::as_str)
                .unwrap_or(user_id)
                .to_owned(),
            access_token: token.to_owned(),
            device_id: resp
                .get("device_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| device_id.map(str::to_owned)),
        })
    }

    async fn sync(&self, since: Option<&str>, timeout_ms: u64) -> ApiResult {
        let mut url = self.url(&["_matrix", "client", "v3", "sync"])?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("timeout", &timeout_ms.to_string());
            q.append_pair("filter", &sync_filter().to_string());
            if let Some(since) = since {
                q.append_pair("since", since);
            }
        }
        self.call(Method::GET, url, None, None).await
    }

    /// Number of joined members of `room_id` (`/rooms/{id}/joined_members`).
    async fn joined_member_count(&self, room_id: &str) -> Result<u64, ChannelError> {
        let url = self.url(&[
            "_matrix",
            "client",
            "v3",
            "rooms",
            room_id,
            "joined_members",
        ])?;
        let body = self.call(Method::GET, url, None, None).await?;
        body.get("joined")
            .and_then(Value::as_object)
            .map(|m| m.len() as u64)
            .ok_or_else(|| ChannelError::Http("joined_members without `joined`".to_owned()))
    }

    async fn join(&self, room_id: &str) -> ApiResult {
        let url = self.url(&["_matrix", "client", "v3", "join", room_id])?;
        self.call(Method::POST, url, Some(&json!({})), None).await
    }

    async fn send_event(
        &self,
        room_id: &str,
        content: &Value,
    ) -> Result<Option<String>, ChannelError> {
        let txn = format!("hespa-{}", Uuid::new_v4().simple());
        let url = self.url(&[
            "_matrix",
            "client",
            "v3",
            "rooms",
            room_id,
            "send",
            "m.room.message",
            &txn,
        ])?;
        let resp = self.call(Method::PUT, url, Some(content), None).await?;
        Ok(resp
            .get("event_id")
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    async fn typing(&self, room_id: &str, user_id: &str) -> ApiResult {
        let url = self.url(&[
            "_matrix", "client", "v3", "rooms", room_id, "typing", user_id,
        ])?;
        self.call(
            Method::PUT,
            url,
            Some(&json!({ "typing": true, "timeout": SYNC_TIMEOUT_MS })),
            None,
        )
        .await
    }

    async fn upload(
        &self,
        filename: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<String, ChannelError> {
        let mut url = self.url(&["_matrix", "media", "v3", "upload"])?;
        url.query_pairs_mut().append_pair("filename", filename);
        let resp = self
            .call(Method::POST, url, None, Some((mime, bytes)))
            .await?;
        resp.get("content_uri")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("mxc://"))
            .map(str::to_owned)
            .ok_or_else(|| ChannelError::Http("upload returned no content_uri".to_owned()))
    }

    /// Downloads `mxc://server/id` into `dest` (authenticated media first, then the legacy
    /// endpoint), refusing more than `max_bytes`.
    async fn download(&self, mxc: &str, dest: &Path, max_bytes: u64) -> Result<u64, ChannelError> {
        let (server, media_id) = parse_mxc(mxc)
            .ok_or_else(|| ChannelError::Http(format!("unsupported media url `{mxc}`")))?;
        let v1 = self.url(&[
            "_matrix", "client", "v1", "media", "download", server, media_id,
        ])?;
        let resp = self.send_once(Method::GET, v1, None, None).await?;
        let resp = if matches!(
            resp.status(),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::BAD_REQUEST
        ) {
            let legacy = self.url(&["_matrix", "media", "v3", "download", server, media_id])?;
            self.send_once(Method::GET, legacy, None, None).await?
        } else {
            resp
        };
        if !resp.status().is_success() {
            return Self::check(resp).await.map(|_| 0);
        }
        if let Some(len) = resp.content_length()
            && len > max_bytes
        {
            return Err(ChannelError::Http(format!(
                "media is {} (limit {})",
                format_bytes(len),
                format_bytes(max_bytes)
            )));
        }
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = tokio::fs::File::create(dest).await?;
        let mut written: u64 = 0;
        let mut resp = resp;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ChannelError::Http(format!("media download failed: {e}")))?
        {
            written += chunk.len() as u64;
            if written > max_bytes {
                drop(file);
                let _ = tokio::fs::remove_file(dest).await;
                return Err(ChannelError::Http(format!(
                    "media exceeds the {} limit",
                    format_bytes(max_bytes)
                )));
            }
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(written)
    }
}

/// `/sync` filter: only what the bridge needs.
fn sync_filter() -> Value {
    json!({
        "presence": { "not_types": ["*"] },
        "account_data": { "types": ["m.direct"] },
        "room": {
            "timeline": {
                "limit": TIMELINE_LIMIT,
                "types": ["m.room.message", "m.room.encrypted", "m.room.encryption", "m.room.member"]
            },
            "state": { "types": ["m.room.member", "m.room.encryption"] },
            "ephemeral": { "not_types": ["*"] },
            "account_data": { "not_types": ["*"] }
        }
    })
}

/// Splits `mxc://server/media_id`.
fn parse_mxc(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.trim().strip_prefix("mxc://")?;
    let (server, id) = rest.split_once('/')?;
    (!server.is_empty() && !id.is_empty() && !id.contains('/')).then_some((server, id))
}

// ============================================================================
// Persisted state (session, sync position)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SavedSession {
    homeserver_url: String,
    user_id: String,
    access_token: String,
    #[serde(default)]
    device_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SyncFile {
    #[serde(default)]
    user_id: String,
    #[serde(default)]
    next_batch: Option<String>,
    /// Rooms that already got the encryption notice.
    #[serde(default)]
    e2ee_notified: Vec<String>,
}

#[derive(Debug, Clone)]
struct Paths {
    session: PathBuf,
    sync: PathBuf,
    /// Direct-message room id -> the user pinned to it at the pairing request.
    pins: PathBuf,
}

impl Paths {
    fn new(data_dir: &Path) -> Self {
        let dir = channels_dir(data_dir);
        Self {
            session: dir.join("matrix-session.json"),
            sync: dir.join("matrix-sync.json"),
            pins: dir.join("matrix-dm-pins.json"),
        }
    }
}

/// Most direct-message pins kept (oldest unapproved requests are dropped first).
const MAX_DM_PINS: usize = 1_000;

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
}

fn write_json<T: Serialize>(path: &Path, value: &T) {
    match serde_json::to_vec_pretty(value) {
        Ok(bytes) => {
            if let Err(err) = write_private_file(path, &bytes) {
                warn!(path = %path.display(), error = %err, "failed to save matrix state");
            }
        }
        Err(err) => warn!(error = %err, "failed to encode matrix state"),
    }
}

fn same_homeserver(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/') == b.trim().trim_end_matches('/')
}

fn non_empty(s: Option<&String>) -> Option<&str> {
    s.map(|s| s.trim()).filter(|s| !s.is_empty())
}

/// Logs in (configured token, cached session, password) and returns the user id.
async fn login(
    api: &MatrixApi,
    config: &MatrixConfig,
    secrets: &MatrixSecrets,
    session_path: &Path,
) -> Result<String, ChannelError> {
    let password = non_empty(secrets.password.as_ref());
    let configured_user = config
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty());
    let saved: Option<SavedSession> = read_json::<SavedSession>(session_path).filter(|s| {
        same_homeserver(&s.homeserver_url, api.base.as_str())
            && configured_user.is_none_or(|u| u == s.user_id)
    });

    if let Some(token) = non_empty(secrets.access_token.as_ref()) {
        api.set_token(Some(token.to_owned()));
        match api.whoami().await {
            Ok((user_id, _)) => {
                if let Some(expected) = configured_user
                    && expected != user_id
                {
                    warn!(%expected, actual = %user_id, "matrix access token belongs to another user than `user_id`");
                }
                return Ok(user_id);
            }
            Err(err) if is_unknown_token(&err) && password.is_some() => {
                warn!("matrix access token was rejected; logging in with the password");
            }
            Err(err) => return Err(err),
        }
    } else if let Some(saved) = &saved {
        api.set_token(Some(saved.access_token.clone()));
        match api.whoami().await {
            Ok((user_id, _)) => return Ok(user_id),
            Err(err) if is_unknown_token(&err) => {
                info!("cached matrix session expired; logging in again");
            }
            Err(err) => return Err(err),
        }
    }

    let Some(password) = password else {
        api.set_token(None);
        return Err(ChannelError::MatrixApi {
            errcode: "M_UNKNOWN_TOKEN".to_owned(),
            description: "the access token was rejected and no password_env is configured"
                .to_owned(),
        });
    };
    let Some(user_id) = configured_user else {
        return Err(ChannelError::Config(
            "matrix password login needs `user_id` under [matrix]".to_owned(),
        ));
    };
    let device_id = saved.as_ref().and_then(|s| s.device_id.as_deref());
    let session = api
        .login_password(user_id, password, &config.device_name, device_id)
        .await?;
    api.set_token(Some(session.access_token.clone()));
    write_json(session_path, &session);
    info!(user_id = %session.user_id, device_id = ?session.device_id, "logged in to matrix");
    Ok(session.user_id)
}

// ============================================================================
// Room bookkeeping and sync processing
// ============================================================================

#[derive(Debug, Default, Clone)]
struct RoomInfo {
    /// Joined members as counted by the server (sync `summary` or `/joined_members`);
    /// `None` when unknown or outdated by a membership change.
    joined_count: Option<u64>,
    encrypted: bool,
}

/// What the bridge knows about its rooms (member counts, encryption).
#[derive(Debug, Default)]
struct Rooms {
    rooms: HashMap<String, RoomInfo>,
    /// Rooms that already got the encryption notice.
    e2ee_notified: HashSet<String>,
}

impl Rooms {
    /// `Some(true)` for a room with exactly two joined members, `None` when the count is
    /// not known.
    fn is_one_to_one(&self, room_id: &str) -> Option<bool> {
        self.rooms
            .get(room_id)
            .and_then(|r| r.joined_count)
            .map(|n| n == 2)
    }

    fn apply_state_event(&mut self, room_id: &str, ev: &Value) {
        let room = self.rooms.entry(room_id.to_owned()).or_default();
        match ev.get("type").and_then(Value::as_str) {
            Some("m.room.encryption") => room.encrypted = true,
            // The count is the server's; a membership change makes ours stale.
            Some("m.room.member") => room.joined_count = None,
            _ => {}
        }
    }
}

/// Result of one sync response.
#[derive(Debug, Default, PartialEq, Eq)]
struct SyncOutcome {
    messages: Vec<InboundMessage>,
    joins: Vec<String>,
    /// Rooms to send the encryption notice to.
    e2ee_notices: Vec<String>,
}

/// Static inputs of sync processing.
#[derive(Debug, Clone)]
struct SyncPolicy {
    me: String,
    auto_join: bool,
    allowed_rooms: Vec<String>,
    allowed_users: Vec<String>,
}

impl SyncPolicy {
    fn from_config(me: &str, config: &MatrixConfig) -> Self {
        Self {
            me: me.to_owned(),
            auto_join: config.auto_join,
            allowed_rooms: config
                .allowed_room_ids
                .iter()
                .map(|r| r.trim().to_owned())
                .collect(),
            allowed_users: config
                .allowed_user_ids
                .iter()
                .map(|u| u.trim().to_owned())
                .collect(),
        }
    }

    fn should_join(&self, room_id: &str, inviter: Option<&str>) -> bool {
        self.auto_join
            && (self.allowed_rooms.iter().any(|r| r == room_id)
                || inviter.is_some_and(|i| self.allowed_users.iter().any(|u| u == i)))
    }
}

fn events_of<'a>(section: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    section
        .get(key)
        .and_then(|s| s.get("events"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// Applies a sync response to `rooms` and extracts what the bridge must act on.
/// `skip_timeline` (first sync) only records state: history is never answered.
fn process_sync(
    resp: &Value,
    policy: &SyncPolicy,
    rooms: &mut Rooms,
    skip_timeline: bool,
    now_ms: i64,
) -> SyncOutcome {
    let mut out = SyncOutcome::default();

    let section = |name: &str| {
        resp.get("rooms")
            .and_then(|r| r.get(name))
            .and_then(Value::as_object)
    };

    if let Some(invites) = section("invite") {
        for (room_id, room) in invites {
            let invite = room
                .get("invite_state")
                .and_then(|s| s.get("events"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|ev| {
                    ev.get("type").and_then(Value::as_str) == Some("m.room.member")
                        && ev.get("state_key").and_then(Value::as_str) == Some(policy.me.as_str())
                });
            let inviter = invite.and_then(|ev| ev.get("sender").and_then(Value::as_str));
            if policy.should_join(room_id, inviter) {
                out.joins.push(room_id.clone());
            } else {
                debug!(%room_id, inviter = ?inviter, "leaving a matrix invite pending (room not allowlisted, inviter not in allowed_user_ids)");
            }
        }
    }

    if let Some(left) = section("leave") {
        for room_id in left.keys() {
            rooms.rooms.remove(room_id);
        }
    }

    let Some(joined) = section("join") else {
        return out;
    };
    for (room_id, room) in joined {
        for ev in events_of(room, "state") {
            rooms.apply_state_event(room_id, ev);
        }
        let timeline: Vec<&Value> = events_of(room, "timeline").collect();
        for ev in &timeline {
            if ev.get("state_key").is_some() {
                rooms.apply_state_event(room_id, ev);
            }
        }
        // The server's count after this sync's changes.
        if let Some(count) = room
            .get("summary")
            .and_then(|s| s.get("m.joined_member_count"))
            .and_then(Value::as_u64)
        {
            rooms.rooms.entry(room_id.clone()).or_default().joined_count = Some(count);
        }
        if skip_timeline {
            continue;
        }
        for ev in timeline {
            let sender = ev.get("sender").and_then(Value::as_str).unwrap_or_default();
            if sender.is_empty() || sender == policy.me {
                continue;
            }
            let ts = ev
                .get("origin_server_ts")
                .and_then(Value::as_i64)
                .unwrap_or(now_ms);
            if now_ms.saturating_sub(ts) > MAX_EVENT_AGE_MS {
                continue;
            }
            match ev.get("type").and_then(Value::as_str) {
                Some("m.room.encrypted") => {
                    rooms.rooms.entry(room_id.clone()).or_default().encrypted = true;
                    if rooms.e2ee_notified.insert(room_id.clone()) {
                        warn!(%room_id, "ignoring an end-to-end encrypted matrix room");
                        out.e2ee_notices.push(room_id.clone());
                    }
                }
                Some("m.room.message") => {
                    // Decided per sender in `MatrixTransport::admit` (pins, allowlist).
                    if let Some(mut msg) = inbound_from_event(room_id, ev, false) {
                        msg.addressed = event_mentions_user(ev, &policy.me);
                        msg.text = strip_leading_mention(&msg.text, &policy.me).to_owned();
                        out.messages.push(msg);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Whether an `m.room.message` mentions `user_id`: listed in `m.mentions`, named in the body
/// or linked as a pill (`https://matrix.to/#/@user:server`) in the formatted body.
fn event_mentions_user(ev: &Value, user_id: &str) -> bool {
    let user_id = user_id.trim();
    if user_id.is_empty() {
        return false;
    }
    let Some(content) = ev.get("content") else {
        return false;
    };
    let listed = content
        .get("m.mentions")
        .and_then(|m| m.get("user_ids"))
        .and_then(Value::as_array)
        .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(user_id)));
    let text_of = |key: &str| content.get(key).and_then(Value::as_str).unwrap_or("");
    let encoded = user_id.replace('@', "%40").replace(':', "%3A");
    listed
        || contains_mention(text_of("body"), user_id)
        || text_of("formatted_body").contains(user_id)
        || text_of("formatted_body").contains(&encoded)
}

/// Strips the quoted reply fallback (`> <@user> ...` lines) from a reply body.
fn strip_reply_fallback(body: &str) -> &str {
    if !body.starts_with("> ") {
        return body;
    }
    let mut rest = body;
    while rest.starts_with('>') {
        match rest.find('\n') {
            Some(nl) => rest = &rest[nl + 1..],
            None => return "",
        }
    }
    rest.trim_start_matches('\n')
}

/// Converts an `m.room.message` event into an inbound message (`None` for edits, notices,
/// encrypted media and empty messages).
fn inbound_from_event(room_id: &str, ev: &Value, is_dm: bool) -> Option<InboundMessage> {
    let content = ev.get("content")?;
    let relates = content.get("m.relates_to");
    if relates
        .and_then(|r| r.get("rel_type"))
        .and_then(Value::as_str)
        == Some("m.replace")
    {
        return None;
    }
    let reply_to_ref = relates
        .and_then(|r| r.get("m.in_reply_to"))
        .and_then(|r| r.get("event_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let raw_body = content.get("body").and_then(Value::as_str).unwrap_or("");
    let body = if reply_to_ref.is_some() {
        strip_reply_fallback(raw_body)
    } else {
        raw_body
    };
    let msgtype = content.get("msgtype").and_then(Value::as_str)?;
    let mut msg = InboundMessage {
        chat: room_id.to_owned(),
        sender: ev.get("sender").and_then(Value::as_str).map(str::to_owned),
        sender_name: None,
        is_dm,
        message_ref: ev
            .get("event_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        reply_to_ref,
        ..InboundMessage::default()
    };
    let media_kind = match msgtype {
        "m.text" | "m.emote" => {
            msg.text = body.trim().to_owned();
            return (!msg.text.is_empty()).then_some(msg);
        }
        "m.image" => MediaKind::Image,
        "m.file" | "m.video" => MediaKind::File,
        "m.audio" => MediaKind::Audio,
        _ => return None,
    };
    let Some(url) = content.get("url").and_then(Value::as_str) else {
        debug!(%room_id, "ignoring matrix media without a plain url (encrypted media)");
        return None;
    };
    let info = content.get("info");
    let filename = content
        .get("filename")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // With a separate `filename`, `body` is a caption.
    if let Some(name) = &filename
        && body.trim() != name.trim()
    {
        msg.text = body.trim().to_owned();
    }
    msg.media.push(InboundMedia {
        kind: media_kind,
        source: url.to_owned(),
        filename: filename.or_else(|| Some(body.trim().to_owned()).filter(|b| !b.is_empty())),
        mime_type: info
            .and_then(|i| i.get("mimetype"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        size: info.and_then(|i| i.get("size")).and_then(Value::as_u64),
    });
    Some(msg)
}

/// Markdown → Matrix HTML (`formatted_body`); raw HTML in the source is escaped.
fn markdown_to_html(markdown: &str) -> String {
    let parser = Parser::new_ext(
        markdown,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES,
    )
    .map(|event| match event {
        Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
        other => other,
    });
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, parser);
    let trimmed = html.trim_end();
    match trimmed
        .strip_prefix("<p>")
        .and_then(|s| s.strip_suffix("</p>"))
    {
        Some(inner) if !inner.contains("<p>") => inner.to_owned(),
        _ => trimmed.to_owned(),
    }
}

fn text_content(body: &str, reply_to: Option<&str>) -> Value {
    let mut content = json!({
        "msgtype": "m.text",
        "body": body,
        "format": "org.matrix.custom.html",
        "formatted_body": markdown_to_html(body),
    });
    if let Some(event_id) = reply_to.filter(|e| e.starts_with('$')) {
        content["m.relates_to"] = json!({ "m.in_reply_to": { "event_id": event_id } });
    }
    content
}

// ============================================================================
// Transport
// ============================================================================

/// The Matrix side of the bridge.
#[derive(Debug)]
pub(crate) struct MatrixTransport {
    api: MatrixApi,
    user_id: RwLock<String>,
    rooms: Mutex<Rooms>,
    /// Direct-message room id -> the only user who may act there (see [`Paths::pins`]).
    pins: Mutex<DmPins>,
}

/// Direct-message rooms and the user pinned to each, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct DmPins {
    #[serde(default)]
    pins: Vec<(String, String)>,
}

impl DmPins {
    fn get(&self, room: &str) -> Option<&str> {
        self.pins
            .iter()
            .find(|(r, _)| r == room)
            .map(|(_, user)| user.as_str())
    }
}

impl MatrixTransport {
    fn new(api: MatrixApi) -> Self {
        Self {
            api,
            user_id: RwLock::new(String::new()),
            rooms: Mutex::new(Rooms::default()),
            pins: Mutex::new(DmPins::default()),
        }
    }

    /// Decides who may act through an inbound message.
    ///
    /// - A pinned direct-message room (paired, or pairing requested) admits only its
    ///   pinned user; anyone else's messages are dropped. This holds after approval, when
    ///   the room is also in `allowed_room_ids`.
    /// - Other allowlisted rooms are never direct messages, so a non-empty
    ///   `allowed_user_ids` always applies there.
    /// - Any other room is a pairing candidate when the server counts exactly two joined
    ///   members; the sender is then pinned to it (first request wins).
    async fn admit(
        &self,
        mut msg: InboundMessage,
        policy: &SyncPolicy,
        pins_path: &Path,
    ) -> Option<InboundMessage> {
        let room = msg.chat.trim().to_owned();
        let sender = msg.sender.clone().filter(|s| !s.trim().is_empty())?;
        let pinned = lock(&self.pins).get(&room).map(str::to_owned);
        if let Some(pinned) = pinned {
            if pinned != sender {
                debug!(%room, %sender, "dropping a message from someone other than the user paired to this matrix room");
                return None;
            }
            msg.is_dm = true;
            return Some(msg);
        }
        if policy.allowed_rooms.contains(&room) {
            // Still a shared room for `allowed_user_ids`, but with only the bot and the
            // sender joined there is nobody else to talk to: no mention gating.
            if lock(&self.rooms).is_one_to_one(&room) == Some(true) {
                msg.addressed = true;
            }
            msg.is_dm = false;
            return Some(msg);
        }
        let known = lock(&self.rooms).is_one_to_one(&room);
        let one_to_one = match known {
            Some(v) => v,
            None => match self.api.joined_member_count(&room).await {
                Ok(count) => {
                    lock(&self.rooms)
                        .rooms
                        .entry(room.clone())
                        .or_default()
                        .joined_count = Some(count);
                    count == 2
                }
                Err(err) => {
                    warn!(%room, error = %err, "could not count matrix room members");
                    false
                }
            },
        };
        msg.is_dm = one_to_one;
        if one_to_one {
            let snapshot = {
                let mut pins = lock(&self.pins);
                pins.pins.push((room, sender));
                let excess = pins.pins.len().saturating_sub(MAX_DM_PINS);
                pins.pins.drain(..excess);
                pins.clone()
            };
            write_json(pins_path, &snapshot);
        }
        Some(msg)
    }

    fn user_id(&self) -> String {
        self.user_id
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_user_id(&self, user_id: &str) {
        let mut guard = self
            .user_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = user_id.to_owned();
    }
}

impl ChatTransport for MatrixTransport {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Matrix
    }

    fn caps(&self) -> TransportCaps {
        TransportCaps {
            style: TextStyle::Markdown,
            chunk_limit: MATRIX_CHUNK_LIMIT,
            max_upload_bytes: MATRIX_MAX_UPLOAD_BYTES,
            pairing: true,
            remote_control: true,
            reply_per_turn: false,
            quote_replies: true,
        }
    }

    /// Inbox pushes go to paired rooms and to rooms the server counts as one-to-one.
    fn is_direct_chat(&self, chat: &str) -> bool {
        let chat = chat.trim();
        lock(&self.pins).get(chat).is_some() || lock(&self.rooms).is_one_to_one(chat) == Some(true)
    }

    async fn send(&self, message: OutboundMessage) -> Result<Option<String>, ChannelError> {
        let content = text_content(&message.text, message.reply_to.as_deref());
        self.api.send_event(message.chat.trim(), &content).await
    }

    async fn send_file(
        &self,
        chat: String,
        reply_to: Option<String>,
        file: OutboundFile,
    ) -> Result<Option<String>, ChannelError> {
        let uri = self
            .api
            .upload(&file.filename, &file.mime_type, &file.bytes)
            .await?;
        let msgtype = if file.mime_type.starts_with("image/") {
            "m.image"
        } else {
            "m.file"
        };
        let mut content = json!({
            "msgtype": msgtype,
            "body": file.caption.as_deref().unwrap_or(&file.filename),
            "filename": file.filename,
            "url": uri,
            "info": { "mimetype": file.mime_type, "size": file.bytes.len() },
        });
        if let Some(event_id) = reply_to.as_deref().filter(|e| e.starts_with('$')) {
            content["m.relates_to"] = json!({ "m.in_reply_to": { "event_id": event_id } });
        }
        self.api.send_event(chat.trim(), &content).await
    }

    async fn typing(&self, chat: String) {
        let user_id = self.user_id();
        if user_id.is_empty() {
            return;
        }
        if let Err(err) = self.api.typing(chat.trim(), &user_id).await {
            debug!(error = %err, "matrix typing notification failed");
        }
    }

    async fn download(
        &self,
        media: InboundMedia,
        dest_dir: PathBuf,
    ) -> Result<(PathBuf, u64), ChannelError> {
        let fallback = match media.kind {
            MediaKind::Audio => "voice.ogg",
            MediaKind::Image => "image",
            MediaKind::File => "file",
        };
        let dest = inbound_attachment_dest(&dest_dir, "mx", media.filename.as_deref(), fallback);
        let size = self
            .api
            .download(&media.source, &dest, MAX_INBOUND_ATTACHMENT_BYTES)
            .await?;
        Ok((dest, size))
    }
}

// ============================================================================
// Bridge entry points and the sync loop
// ============================================================================

fn validate(config: &MatrixConfig, secrets: &MatrixSecrets) -> Result<(), ChannelError> {
    if config.default_bot.trim().is_empty() {
        return Err(ChannelError::Config(
            "matrix `default_bot` must not be empty".to_owned(),
        ));
    }
    let has_token = non_empty(secrets.access_token.as_ref()).is_some();
    let has_password = non_empty(secrets.password.as_ref()).is_some();
    if !has_token && !has_password {
        return Err(ChannelError::Config(
            "matrix needs `access_token_env` or `password_env` (with `user_id`) under [matrix]"
                .to_owned(),
        ));
    }
    if !has_token
        && config
            .user_id
            .as_deref()
            .is_none_or(|u| u.trim().is_empty())
    {
        return Err(ChannelError::Config(
            "matrix password login needs `user_id` under [matrix]".to_owned(),
        ));
    }
    Ok(())
}

/// Runs the bridge until a fatal error.
pub(crate) async fn run(
    options: BridgeOptions,
    config: MatrixConfig,
    secrets: MatrixSecrets,
) -> Result<(), ChannelError> {
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    run_with(options, config, secrets, shutdown_rx).await
}

/// [`run`] with a shutdown signal.
pub(crate) async fn run_with(
    options: BridgeOptions,
    config: MatrixConfig,
    secrets: MatrixSecrets,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(), ChannelError> {
    validate(&config, &secrets)?;
    let api = MatrixApi::new(&config.homeserver_url)?;
    let transport = Arc::new(MatrixTransport::new(api));

    let mut core = CoreConfig::new(ChannelKind::Matrix, &options, config.default_bot.clone());
    core.allowed_chats = config.allowed_room_ids.clone();
    core.allowed_user_ids = config.allowed_user_ids.clone();
    core.push_postfach = config.push_postfach;
    if config.allowed_user_ids.is_empty() && !config.allowed_room_ids.is_empty() {
        info!(
            "matrix allowed_user_ids is empty: every member of an allowlisted room can prompt bots"
        );
    }

    let (handle, events) = chat_core::channel();
    let paths = Paths::new(&options.data_dir);
    let sync_task = tokio::spawn(sync_loop(
        Arc::clone(&transport),
        handle,
        config,
        secrets,
        paths,
        shutdown_rx.clone(),
    ));
    let result = chat_core::run_until(core, transport, events, shutdown_rx).await;
    sync_task.abort();
    result
}

async fn sleep_or_shutdown(delay: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => *shutdown_rx.borrow(),
        res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
    }
}

fn backoff(idx: &mut usize) -> Duration {
    let secs = SYNC_BACKOFF_SECS[(*idx).min(SYNC_BACKOFF_SECS.len() - 1)];
    *idx = (*idx + 1).min(SYNC_BACKOFF_SECS.len() - 1);
    Duration::from_secs(secs)
}

/// Logs in with retries; `None` when the bridge must stop.
async fn login_with_retry(
    transport: &MatrixTransport,
    handle: &CoreHandle,
    config: &MatrixConfig,
    secrets: &MatrixSecrets,
    paths: &Paths,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> Option<String> {
    let mut idx = 0;
    loop {
        match login(&transport.api, config, secrets, &paths.session).await {
            Ok(user_id) => return Some(user_id),
            Err(err) if is_fatal(&err) => {
                handle.fatal(err).await;
                return None;
            }
            Err(err) => {
                warn!(error = %err, "matrix login failed; retrying");
                let wait = err.retry_after().unwrap_or_else(|| backoff(&mut idx));
                handle
                    .status(ChannelState::Degraded, Some(format!("login failed: {err}")))
                    .await;
                if sleep_or_shutdown(wait, shutdown_rx).await {
                    return None;
                }
            }
        }
    }
}

async fn sync_loop(
    transport: Arc<MatrixTransport>,
    handle: CoreHandle,
    config: MatrixConfig,
    secrets: MatrixSecrets,
    paths: Paths,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let Some(mut user_id) = login_with_retry(
        &transport,
        &handle,
        &config,
        &secrets,
        &paths,
        &mut shutdown_rx,
    )
    .await
    else {
        return;
    };
    transport.set_user_id(&user_id);
    handle.account(user_id.clone()).await;

    let mut state: SyncFile = read_json::<SyncFile>(&paths.sync)
        .filter(|s| s.user_id == user_id)
        .unwrap_or_else(|| SyncFile {
            user_id: user_id.clone(),
            ..SyncFile::default()
        });
    lock(&transport.rooms).e2ee_notified = state.e2ee_notified.iter().cloned().collect();
    *lock(&transport.pins) = read_json::<DmPins>(&paths.pins).unwrap_or_default();
    let mut idx = 0;
    loop {
        if *shutdown_rx.borrow() || handle.is_closed() {
            return;
        }
        let initial = state.next_batch.is_none();
        let timeout = if initial { 0 } else { SYNC_TIMEOUT_MS };
        let resp = tokio::select! {
            resp = transport.api.sync(state.next_batch.as_deref(), timeout) => resp,
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return;
                }
                continue;
            }
        };
        match resp {
            Ok(body) => {
                idx = 0;
                handle.status(ChannelState::Connected, None).await;
                let policy = SyncPolicy::from_config(&user_id, &config);
                let outcome = {
                    let mut rooms = lock(&transport.rooms);
                    let outcome = process_sync(
                        &body,
                        &policy,
                        &mut rooms,
                        initial,
                        chrono::Utc::now().timestamp_millis(),
                    );
                    state.e2ee_notified = rooms.e2ee_notified.iter().cloned().collect();
                    outcome
                };
                act_on(&transport, &handle, outcome, &policy, &paths.pins).await;
                if let Some(next) = body.get("next_batch").and_then(Value::as_str) {
                    state.next_batch = Some(next.to_owned());
                    state.e2ee_notified.sort();
                    write_json(&paths.sync, &state);
                }
            }
            Err(err) if is_unknown_token(&err) => {
                if non_empty(secrets.password.as_ref()).is_none() {
                    handle.fatal(err).await;
                    return;
                }
                warn!("matrix access token rejected during sync; logging in again");
                handle
                    .status(ChannelState::Degraded, Some("re-authenticating".to_owned()))
                    .await;
                let relogin_secrets = MatrixSecrets {
                    access_token: None,
                    password: secrets.password.clone(),
                };
                match login_with_retry(
                    &transport,
                    &handle,
                    &config,
                    &relogin_secrets,
                    &paths,
                    &mut shutdown_rx,
                )
                .await
                {
                    Some(id) => {
                        user_id = id;
                        transport.set_user_id(&user_id);
                    }
                    None => return,
                }
            }
            Err(err) if is_fatal(&err) => {
                handle.fatal(err).await;
                return;
            }
            Err(err) => {
                warn!(error = %err, "matrix sync failed; retrying");
                handle
                    .status(ChannelState::Degraded, Some(format!("sync failed: {err}")))
                    .await;
                let wait = err.retry_after().unwrap_or_else(|| backoff(&mut idx));
                if sleep_or_shutdown(wait, &mut shutdown_rx).await {
                    return;
                }
            }
        }
    }
}

async fn act_on(
    transport: &MatrixTransport,
    handle: &CoreHandle,
    outcome: SyncOutcome,
    policy: &SyncPolicy,
    pins_path: &Path,
) {
    for room_id in outcome.joins {
        match transport.api.join(&room_id).await {
            Ok(_) => info!(%room_id, "joined matrix room"),
            Err(err) => warn!(%room_id, error = %err, "failed to join matrix room"),
        }
    }
    for room_id in outcome.e2ee_notices {
        let content = text_content(E2EE_NOTICE, None);
        if let Err(err) = transport.api.send_event(&room_id, &content).await {
            warn!(%room_id, error = %err, "failed to send the encryption notice");
        }
    }
    for msg in outcome.messages {
        let Some(msg) = transport.admit(msg, policy, pins_path).await else {
            continue;
        };
        if !handle.message(msg).await {
            return;
        }
    }
}

#[cfg(test)]
#[path = "matrix_tests.rs"]
mod tests;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "matrix_proptests.rs"]
mod proptests;
