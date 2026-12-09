//! Signed, short-lived notification action tokens.
//!
//! An Allow/Deny button in a Web Push or `ntfy` notification calls
//! `POST /push/action/<token>`. The token authorizes exactly one decision for exactly
//! one pending prompt until it expires, and is accepted once. It is an HMAC-SHA256
//! signature under a daemon-held key (`<data_dir>/remote/action.key`), never the daemon
//! auth token, so a leaked notification cannot be used for anything else.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use ring::hmac;
use serde::{Deserialize, Serialize};
use tracing::warn;
use uuid::Uuid;

use super::{b64url, b64url_decode, random_bytes};

/// Token format version prefix.
const TOKEN_PREFIX: &str = "a1";

/// How long an action token stays valid.
pub const ACTION_TOKEN_TTL_SECS: i64 = 3600;

/// Decision carried by an action token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionDecision {
    Allow,
    Deny,
}

impl ActionDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

/// Signed claims of an action token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionClaims {
    /// Session the prompt belongs to.
    #[serde(rename = "s")]
    pub session_id: Uuid,
    /// Pending prompt request id.
    #[serde(rename = "r")]
    pub request_id: String,
    #[serde(rename = "d")]
    pub decision: ActionDecision,
    /// Expiry (Unix seconds).
    #[serde(rename = "e")]
    pub exp: i64,
    /// Random nonce (single use).
    #[serde(rename = "n")]
    pub nonce: String,
}

/// Why an action token was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionTokenError {
    Malformed,
    BadSignature,
    Expired,
    AlreadyUsed,
}

impl ActionTokenError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Malformed | Self::BadSignature => "invalid action token",
            Self::Expired => "this notification action has expired; open Hespa to answer",
            Self::AlreadyUsed => "this notification action was already used",
        }
    }
}

/// Signs and verifies action tokens.
pub struct ActionSigner {
    key: hmac::Key,
    used: Mutex<HashMap<String, i64>>,
}

impl std::fmt::Debug for ActionSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionSigner").finish_non_exhaustive()
    }
}

impl ActionSigner {
    /// Signer with an explicit key (tests).
    pub fn with_key(key: &[u8]) -> Self {
        Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, key),
            used: Mutex::new(HashMap::new()),
        }
    }

    /// Loads the key from `path`, creating a fresh random one (`0o600`) when missing.
    pub fn load_or_create(path: &Path) -> Self {
        if let Ok(bytes) = std::fs::read(path)
            && bytes.len() == 32
        {
            return Self::with_key(&bytes);
        }
        let key = random_bytes::<32>();
        if let Err(err) = hespa_engine::secure_file::write_private_file_atomic(path, &key) {
            warn!(error = %err, "failed persisting notification action key; actions stop working after a restart");
        }
        Self::with_key(&key)
    }

    /// Issues a token for one decision on one pending prompt.
    pub fn issue(
        &self,
        session_id: Uuid,
        request_id: &str,
        decision: ActionDecision,
        now: DateTime<Utc>,
    ) -> String {
        let claims = ActionClaims {
            session_id,
            request_id: request_id.to_owned(),
            decision,
            exp: now.timestamp() + ACTION_TOKEN_TTL_SECS,
            nonce: b64url(&random_bytes::<12>()),
        };
        let payload = b64url(&serde_json::to_vec(&claims).unwrap_or_default());
        let signed = format!("{TOKEN_PREFIX}.{payload}");
        let tag = hmac::sign(&self.key, signed.as_bytes());
        format!("{signed}.{}", b64url(tag.as_ref()))
    }

    /// Verifies signature and expiry without consuming the token.
    pub fn verify(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<ActionClaims, ActionTokenError> {
        let token = token.trim();
        if token.len() > 1024 {
            return Err(ActionTokenError::Malformed);
        }
        let (signed, sig) = token.rsplit_once('.').ok_or(ActionTokenError::Malformed)?;
        let (prefix, payload) = signed.split_once('.').ok_or(ActionTokenError::Malformed)?;
        if prefix != TOKEN_PREFIX {
            return Err(ActionTokenError::Malformed);
        }
        let sig = b64url_decode(sig).ok_or(ActionTokenError::Malformed)?;
        hmac::verify(&self.key, signed.as_bytes(), &sig)
            .map_err(|_| ActionTokenError::BadSignature)?;
        let claims: ActionClaims = b64url_decode(payload)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or(ActionTokenError::Malformed)?;
        if claims.exp <= now.timestamp() {
            return Err(ActionTokenError::Expired);
        }
        Ok(claims)
    }

    /// Verifies and consumes the token: a second call with the same token fails.
    pub fn redeem(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<ActionClaims, ActionTokenError> {
        let claims = self.verify(token, now)?;
        let mut used = self
            .used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ts = now.timestamp();
        used.retain(|_, exp| *exp > ts);
        if used.contains_key(&claims.nonce) {
            return Err(ActionTokenError::AlreadyUsed);
        }
        used.insert(claims.nonce.clone(), claims.exp);
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn tokens_round_trip_and_are_single_use() {
        let signer = ActionSigner::with_key(b"0123456789abcdef0123456789abcdef");
        let now = Utc::now();
        let sid = Uuid::new_v4();
        let token = signer.issue(sid, "req-1", ActionDecision::Allow, now);
        assert!(token.starts_with("a1."));
        let claims = signer.redeem(&token, now).unwrap();
        assert_eq!(claims.session_id, sid);
        assert_eq!(claims.request_id, "req-1");
        assert_eq!(claims.decision, ActionDecision::Allow);
        assert_eq!(
            signer.redeem(&token, now),
            Err(ActionTokenError::AlreadyUsed)
        );
    }

    #[test]
    fn tampered_foreign_and_expired_tokens_are_rejected() {
        let signer = ActionSigner::with_key(b"0123456789abcdef0123456789abcdef");
        let other = ActionSigner::with_key(b"ffffffffffffffffffffffffffffffff");
        let now = Utc::now();
        let token = signer.issue(Uuid::new_v4(), "req-1", ActionDecision::Deny, now);

        // Signed by a different key.
        assert_eq!(
            other.verify(&token, now),
            Err(ActionTokenError::BadSignature)
        );

        // Payload swapped for one that allows instead of denies.
        let (_, rest) = token.split_once('.').unwrap();
        let (_, sig) = rest.rsplit_once('.').unwrap();
        let forged_claims = ActionClaims {
            session_id: Uuid::new_v4(),
            request_id: "req-1".to_owned(),
            decision: ActionDecision::Allow,
            exp: now.timestamp() + 60,
            nonce: "x".to_owned(),
        };
        let forged = format!(
            "a1.{}.{sig}",
            b64url(&serde_json::to_vec(&forged_claims).unwrap())
        );
        assert_eq!(
            signer.verify(&forged, now),
            Err(ActionTokenError::BadSignature)
        );

        assert_eq!(
            signer.verify("garbage", now),
            Err(ActionTokenError::Malformed)
        );
        assert_eq!(
            signer.verify(&token, now + Duration::seconds(ACTION_TOKEN_TTL_SECS + 1)),
            Err(ActionTokenError::Expired)
        );
    }

    #[test]
    fn key_persists_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("action.key");
        let first = ActionSigner::load_or_create(&path);
        let now = Utc::now();
        let token = first.issue(Uuid::new_v4(), "r", ActionDecision::Allow, now);
        let second = ActionSigner::load_or_create(&path);
        assert!(second.verify(&token, now).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
