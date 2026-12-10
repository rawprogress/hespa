//! Peer tokens: restricted credentials for other Hespa daemons (`hpt1.…`).
//!
//! The token is an opaque random secret; the daemon stores only its SHA-256 hash in
//! `<data_dir>/remote/peer_tokens.json` (owner-only) with a short public id for listing
//! and revocation. A peer token never grants more than its [`PeerScope`]s.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use hespa_proto::{PeerScope, PeerTokenInfo};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::remote::{b64url, hex, random_bytes};

/// Prefix of peer token secrets (versioned so the format can change later).
pub const PEER_TOKEN_PREFIX: &str = "hpt1.";

/// Most peer tokens kept at once.
const MAX_TOKENS: usize = 64;

/// `last_used_at` is persisted at most this often per token.
const TOUCH_INTERVAL_SECS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TokenRecord {
    id: String,
    /// Lowercase hex SHA-256 of the full token.
    secret_sha256: String,
    name: String,
    scopes: Vec<PeerScope>,
    created_at: DateTime<Utc>,
    #[serde(default)]
    last_used_at: Option<DateTime<Utc>>,
}

impl TokenRecord {
    fn info(&self) -> PeerTokenInfo {
        PeerTokenInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            scopes: self.scopes.clone(),
            created_at: self.created_at,
            last_used_at: self.last_used_at,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TokenFile {
    #[serde(default)]
    tokens: Vec<TokenRecord>,
}

/// An authenticated peer connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerGrant {
    pub token_id: String,
    pub name: String,
    pub scopes: Vec<PeerScope>,
}

impl PeerGrant {
    pub fn allows(&self, scope: PeerScope) -> bool {
        self.scopes.contains(&scope)
    }
}

/// Whether a Bearer credential looks like a peer token (checked before the daemon token).
pub fn is_peer_token(secret: &str) -> bool {
    secret.trim().starts_with(PEER_TOKEN_PREFIX)
}

/// Persistent store of peer tokens.
#[derive(Debug)]
pub struct PeerTokenStore {
    path: PathBuf,
    inner: Mutex<Vec<TokenRecord>>,
}

impl PeerTokenStore {
    /// Loads tokens from `path` (missing or unreadable files start empty).
    pub fn open(path: &Path) -> Self {
        let tokens = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<TokenFile>(&bytes).ok())
            .map(|f| f.tokens)
            .unwrap_or_default();
        Self {
            path: path.to_path_buf(),
            inner: Mutex::new(tokens),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<TokenRecord>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn persist(&self, tokens: &[TokenRecord]) {
        let file = TokenFile {
            tokens: tokens.to_vec(),
        };
        match serde_json::to_vec_pretty(&file) {
            Ok(bytes) => {
                if let Some(parent) = self.path.parent()
                    && let Err(err) = hespa_engine::secure_file::create_private_dir_all(parent)
                {
                    warn!(error = %err, "failed creating the peer token directory");
                }
                if let Err(err) =
                    hespa_engine::secure_file::write_private_file_atomic(&self.path, &bytes)
                {
                    warn!(error = %err, "failed persisting peer tokens");
                }
            }
            Err(err) => warn!(error = %err, "failed serializing peer tokens"),
        }
    }

    /// Creates a token; returns its public info and the secret (the only copy).
    pub fn create(
        &self,
        name: &str,
        scopes: &[PeerScope],
        now: DateTime<Utc>,
    ) -> Result<(PeerTokenInfo, String), String> {
        let name = name.trim();
        if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
            return Err("peer token name must be 1-64 printable characters".to_owned());
        }
        let mut scopes = scopes.to_vec();
        scopes.sort();
        scopes.dedup();
        if scopes.is_empty() {
            return Err("a peer token needs at least one scope (read, message)".to_owned());
        }
        let mut tokens = self.lock();
        if tokens.len() >= MAX_TOKENS {
            return Err(format!(
                "at most {MAX_TOKENS} peer tokens; revoke unused ones first"
            ));
        }
        let secret = format!("{PEER_TOKEN_PREFIX}{}", b64url(&random_bytes::<32>()));
        let mut id = hex(&random_bytes::<4>());
        while tokens.iter().any(|t| t.id == id) {
            id = hex(&random_bytes::<4>());
        }
        let record = TokenRecord {
            id,
            secret_sha256: crate::hooks::sha256_hex(secret.as_bytes()),
            name: name.to_owned(),
            scopes,
            created_at: now,
            last_used_at: None,
        };
        let info = record.info();
        tokens.push(record);
        self.persist(&tokens);
        Ok((info, secret))
    }

    /// Validates a Bearer secret.
    pub fn validate(&self, secret: &str, now: DateTime<Utc>) -> Option<PeerGrant> {
        let secret = secret.trim();
        if !is_peer_token(secret) || secret.len() > 128 {
            return None;
        }
        let hash = crate::hooks::sha256_hex(secret.as_bytes());
        let mut tokens = self.lock();
        let record = tokens.iter_mut().find(|t| {
            crate::server::constant_time_eq(t.secret_sha256.as_bytes(), hash.as_bytes())
        })?;
        let grant = PeerGrant {
            token_id: record.id.clone(),
            name: record.name.clone(),
            scopes: record.scopes.clone(),
        };
        let stale = record
            .last_used_at
            .is_none_or(|at| (now - at).num_seconds() >= TOUCH_INTERVAL_SECS);
        if stale {
            record.last_used_at = Some(now);
            self.persist(&tokens);
        }
        Some(grant)
    }

    /// Whether the token with `id` still exists (open connections close on revocation).
    pub fn is_active(&self, id: &str) -> bool {
        self.lock().iter().any(|t| t.id == id)
    }

    /// Removes the token `id` (or every token for `"all"`); returns the removed ids.
    pub fn revoke(&self, id: &str) -> Vec<String> {
        let id = id.trim();
        let mut tokens = self.lock();
        let removed: Vec<String> = tokens
            .iter()
            .filter(|t| id == "all" || t.id.eq_ignore_ascii_case(id))
            .map(|t| t.id.clone())
            .collect();
        if !removed.is_empty() {
            tokens.retain(|t| !removed.contains(&t.id));
            self.persist(&tokens);
        }
        removed
    }

    /// Tokens, newest first.
    pub fn list(&self) -> Vec<PeerTokenInfo> {
        let mut out: Vec<PeerTokenInfo> = self.lock().iter().map(TokenRecord::info).collect();
        out.sort_by_key(|t| std::cmp::Reverse(t.created_at));
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, PeerTokenStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = PeerTokenStore::open(&dir.path().join("remote").join("peer_tokens.json"));
        (dir, store)
    }

    #[test]
    fn tokens_validate_until_revoked_and_store_only_hashes() {
        let (dir, store) = store();
        let now = Utc::now();
        let (info, secret) = store
            .create("mini", &[PeerScope::Message, PeerScope::Read], now)
            .unwrap();
        assert!(secret.starts_with(PEER_TOKEN_PREFIX));
        assert_eq!(info.scopes, vec![PeerScope::Read, PeerScope::Message]);

        let grant = store.validate(&secret, now).unwrap();
        assert_eq!(grant.token_id, info.id);
        assert!(grant.allows(PeerScope::Message));
        assert!(store.validate("hpt1.wrong", now).is_none());
        assert!(store.validate("not-a-peer-token", now).is_none());

        let raw =
            std::fs::read_to_string(dir.path().join("remote").join("peer_tokens.json")).unwrap();
        assert!(!raw.contains(&secret), "the secret must never be persisted");

        // Reopening keeps the token.
        let reopened = PeerTokenStore::open(&dir.path().join("remote").join("peer_tokens.json"));
        assert!(reopened.validate(&secret, now).is_some());

        assert_eq!(store.revoke(&info.id.to_uppercase()), vec![info.id.clone()]);
        assert!(store.validate(&secret, now).is_none());
        assert!(!store.is_active(&info.id));
    }

    #[test]
    fn create_rejects_empty_names_and_scopes() {
        let (_dir, store) = store();
        let now = Utc::now();
        assert!(store.create("  ", &[PeerScope::Read], now).is_err());
        assert!(store.create("mini", &[], now).is_err());
        let (_, _) = store.create("a", &[PeerScope::Read], now).unwrap();
        let (_, _) = store.create("b", &[PeerScope::Read], now).unwrap();
        assert_eq!(store.revoke("all").len(), 2);
        assert!(store.list().is_empty());
    }

    #[test]
    fn last_used_is_recorded() {
        let (_dir, store) = store();
        let now = Utc::now();
        let (_, secret) = store.create("mini", &[PeerScope::Read], now).unwrap();
        assert_eq!(store.list()[0].last_used_at, None);
        store.validate(&secret, now).unwrap();
        assert_eq!(store.list()[0].last_used_at, Some(now));
    }
}
