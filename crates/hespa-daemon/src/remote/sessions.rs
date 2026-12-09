//! Web PWA device sessions: the `hespa_session` cookie holds an opaque random secret;
//! the daemon stores only its SHA-256 hash, with a short public id for listing and
//! revocation. Sessions expire after `[remote] session_days` without use (sliding).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use hespa_proto::{WebSessionInfo, WebSessionOrigin};
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::random_bytes;

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "hespa_session";

/// Prefix of session cookie values (versioned so the format can change later).
const COOKIE_PREFIX: &str = "hs1.";

/// Most sessions kept at once; the least recently used one is dropped beyond this.
const MAX_SESSIONS: usize = 64;

/// `last_seen_at` is persisted at most this often per session.
const TOUCH_INTERVAL_SECS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SessionRecord {
    id: String,
    /// Lowercase hex SHA-256 of the full cookie value.
    secret_sha256: String,
    label: String,
    #[serde(default)]
    origin: WebSessionOrigin,
    created_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SessionFile {
    #[serde(default)]
    sessions: Vec<SessionRecord>,
}

/// A validated session (public fields only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidSession {
    pub id: String,
    pub label: String,
    pub expires_at: DateTime<Utc>,
}

/// Persistent store of Web PWA device sessions (`<data_dir>/remote/web_sessions.json`).
#[derive(Debug)]
pub struct WebSessionStore {
    path: PathBuf,
    inner: Mutex<Vec<SessionRecord>>,
}

impl WebSessionStore {
    /// Loads sessions from `path` (missing or unreadable files start empty).
    pub fn open(path: &Path) -> Self {
        let sessions = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SessionFile>(&bytes).ok())
            .map(|f| f.sessions)
            .unwrap_or_default();
        Self {
            path: path.to_path_buf(),
            inner: Mutex::new(sessions),
        }
    }

    fn persist(&self, sessions: &[SessionRecord]) {
        let file = SessionFile {
            sessions: sessions.to_vec(),
        };
        match serde_json::to_vec_pretty(&file) {
            Ok(bytes) => {
                if let Err(err) =
                    hespa_engine::secure_file::write_private_file_atomic(&self.path, &bytes)
                {
                    warn!(error = %err, "failed persisting Web PWA sessions");
                }
            }
            Err(err) => warn!(error = %err, "failed serializing Web PWA sessions"),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<SessionRecord>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Creates a session and returns the cookie value (the only copy of the secret).
    pub fn create(
        &self,
        origin: WebSessionOrigin,
        user_agent: Option<&str>,
        ttl_days: u32,
        now: DateTime<Utc>,
    ) -> (String, ValidSession) {
        let cookie = format!("{COOKIE_PREFIX}{}", super::b64url(&random_bytes::<32>()));
        let id = super::hex(&random_bytes::<4>());
        let record = SessionRecord {
            id: id.clone(),
            secret_sha256: crate::hooks::sha256_hex(cookie.as_bytes()),
            label: device_label(user_agent),
            origin,
            created_at: now,
            last_seen_at: now,
            expires_at: now + ttl(ttl_days),
        };
        let valid = ValidSession {
            id,
            label: record.label.clone(),
            expires_at: record.expires_at,
        };
        let mut sessions = self.lock();
        sessions.retain(|s| s.expires_at > now);
        sessions.push(record);
        if sessions.len() > MAX_SESSIONS {
            sessions.sort_by_key(|s| std::cmp::Reverse(s.last_seen_at));
            sessions.truncate(MAX_SESSIONS);
        }
        self.persist(&sessions);
        (cookie, valid)
    }

    /// Validates a cookie value, sliding its expiry forward. Expired sessions are removed.
    pub fn validate(
        &self,
        cookie: &str,
        ttl_days: u32,
        now: DateTime<Utc>,
    ) -> Option<ValidSession> {
        let cookie = cookie.trim();
        if !cookie.starts_with(COOKIE_PREFIX) || cookie.len() > 128 {
            return None;
        }
        let hash = crate::hooks::sha256_hex(cookie.as_bytes());
        let mut sessions = self.lock();
        let before = sessions.len();
        sessions.retain(|s| s.expires_at > now);
        let mut changed = sessions.len() != before;
        let found = sessions
            .iter_mut()
            .find(|s| crate::server::constant_time_eq(s.secret_sha256.as_bytes(), hash.as_bytes()));
        let result = found.map(|record| {
            if (now - record.last_seen_at).num_seconds() >= TOUCH_INTERVAL_SECS {
                record.last_seen_at = now;
                record.expires_at = now + ttl(ttl_days);
                changed = true;
            }
            ValidSession {
                id: record.id.clone(),
                label: record.label.clone(),
                expires_at: record.expires_at,
            }
        });
        if changed {
            self.persist(&sessions);
        }
        result
    }

    /// Whether the session with public `id` still exists and is unexpired.
    pub fn is_active(&self, id: &str, now: DateTime<Utc>) -> bool {
        self.lock().iter().any(|s| s.id == id && s.expires_at > now)
    }

    /// Removes the session with public `id` (or every session for `"all"`). Returns the
    /// ids that were removed.
    pub fn revoke(&self, id: &str) -> Vec<String> {
        let mut sessions = self.lock();
        let id = id.trim();
        let removed: Vec<String> = sessions
            .iter()
            .filter(|s| id == "all" || s.id.eq_ignore_ascii_case(id))
            .map(|s| s.id.clone())
            .collect();
        if !removed.is_empty() {
            sessions.retain(|s| !removed.contains(&s.id));
            self.persist(&sessions);
        }
        removed
    }

    /// Unexpired sessions, most recently used first (push counts filled in by the caller).
    pub fn list(&self, now: DateTime<Utc>) -> Vec<WebSessionInfo> {
        let mut out: Vec<WebSessionInfo> = self
            .lock()
            .iter()
            .filter(|s| s.expires_at > now)
            .map(|s| WebSessionInfo {
                id: s.id.clone(),
                label: s.label.clone(),
                origin: s.origin,
                created_at: s.created_at,
                last_seen_at: s.last_seen_at,
                expires_at: s.expires_at,
                push_subscriptions: 0,
            })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.last_seen_at));
        out
    }
}

fn ttl(days: u32) -> Duration {
    Duration::days(i64::from(days.clamp(1, 365)))
}

/// Short device label from a browser user agent ("Safari on iPhone", "Chrome on Android").
pub fn device_label(user_agent: Option<&str>) -> String {
    let Some(ua) = user_agent.map(str::trim).filter(|s| !s.is_empty()) else {
        return "Unknown browser".to_owned();
    };
    let platform = if ua.contains("iPhone") {
        "iPhone"
    } else if ua.contains("iPad") {
        "iPad"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") {
        "macOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("CrOS") {
        "ChromeOS"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        ""
    };
    let browser = if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("OPR/") || ua.contains("Opera") {
        "Opera"
    } else if ua.contains("Firefox/") || ua.contains("FxiOS/") {
        "Firefox"
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    if platform.is_empty() {
        browser.to_owned()
    } else {
        format!("{browser} on {platform}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, WebSessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = WebSessionStore::open(&dir.path().join("web_sessions.json"));
        (dir, store)
    }

    #[test]
    fn cookie_is_opaque_and_validates_until_revoked() {
        let (dir, store) = store();
        let now = Utc::now();
        let (cookie, session) = store.create(
            WebSessionOrigin::Token,
            Some("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Version/18.0 Mobile/15E148 Safari/604.1"),
            30,
            now,
        );
        assert!(cookie.starts_with("hs1."));
        assert_eq!(session.label, "Safari on iPhone");
        let valid = store.validate(&cookie, 30, now).unwrap();
        assert_eq!(valid.id, session.id);
        assert!(store.validate("hs1.forged", 30, now).is_none());
        assert!(store.validate("not-a-session", 30, now).is_none());

        // Only the hash is persisted, never the cookie value.
        let on_disk = std::fs::read_to_string(dir.path().join("web_sessions.json")).unwrap();
        assert!(!on_disk.contains(&cookie));
        assert!(on_disk.contains(&crate::hooks::sha256_hex(cookie.as_bytes())));

        // Survives a reload.
        let reloaded = WebSessionStore::open(&dir.path().join("web_sessions.json"));
        assert!(reloaded.validate(&cookie, 30, now).is_some());

        assert_eq!(reloaded.revoke(&session.id), vec![session.id.clone()]);
        assert!(reloaded.validate(&cookie, 30, now).is_none());
        assert!(!reloaded.is_active(&session.id, now));
    }

    #[test]
    fn sessions_expire_and_sliding_use_extends_them() {
        let (_dir, store) = store();
        let start = Utc::now();
        let (cookie, created) = store.create(WebSessionOrigin::Pairing, None, 30, start);
        assert_eq!(created.expires_at, start + Duration::days(30));

        // Used on day 20: expiry slides to day 50.
        let day20 = start + Duration::days(20);
        let slid = store.validate(&cookie, 30, day20).unwrap();
        assert_eq!(slid.expires_at, day20 + Duration::days(30));

        // Still valid on day 45 (would have expired on day 30 without sliding).
        assert!(
            store
                .validate(&cookie, 30, start + Duration::days(45))
                .is_some()
        );

        // Unused for longer than the TTL: gone, and pruned from the list.
        let late = start + Duration::days(45) + Duration::days(31);
        assert!(store.validate(&cookie, 30, late).is_none());
        assert!(store.list(late).is_empty());
    }

    #[test]
    fn revoke_all_removes_every_session() {
        let (_dir, store) = store();
        let now = Utc::now();
        let (a, _) = store.create(WebSessionOrigin::Token, None, 30, now);
        let (b, _) = store.create(WebSessionOrigin::Pairing, None, 30, now);
        assert_eq!(store.list(now).len(), 2);
        assert_eq!(store.revoke("all").len(), 2);
        assert!(store.validate(&a, 30, now).is_none());
        assert!(store.validate(&b, 30, now).is_none());
        assert!(store.revoke("unknown").is_empty());
    }

    #[test]
    fn device_labels_cover_common_browsers() {
        assert_eq!(
            device_label(Some(
                "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 Chrome/126.0 Mobile Safari/537.36"
            )),
            "Chrome on Android"
        );
        assert_eq!(
            device_label(Some(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:128.0) Gecko/20100101 Firefox/128.0"
            )),
            "Firefox on macOS"
        );
        assert_eq!(device_label(None), "Unknown browser");
    }
}
