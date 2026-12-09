//! Web Push (RFC 8030) with VAPID (RFC 8292) and `aes128gcm` payload encryption
//! (RFC 8188 / RFC 8291), implemented on `ring`.
//!
//! The daemon talks directly to the push service named in each browser subscription
//! (Apple, Google, Mozilla, …). There is no Hespa relay: payloads are end-to-end
//! encrypted to the subscribing browser, so the push service only sees ciphertext, the
//! endpoint, and the VAPID public key.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use ring::rand::SystemRandom;
use ring::signature::{self, EcdsaKeyPair, KeyPair};
use ring::{aead, agreement, hkdf};
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::{b64url, b64url_decode, random_bytes};

/// Largest plaintext that fits one 4096-byte record (RFC 8291 §4: 4096 - 16 tag - 1 pad
/// delimiter - 86 header bytes are typical limits; we stay conservative).
pub const MAX_PAYLOAD_BYTES: usize = 3800;

/// Record size advertised in the `aes128gcm` header.
const RECORD_SIZE: u32 = 4096;

/// Most subscriptions kept at once.
const MAX_SUBSCRIPTIONS: usize = 64;

/// Default VAPID `sub` claim: the project's public URL (override with
/// `[notifications] web_push_subject`).
pub const DEFAULT_VAPID_SUBJECT: &str = "https://github.com/rawprogress/hespa";

/// Lifetime of a VAPID JWT (push services accept at most 24 h).
const VAPID_JWT_TTL_SECS: i64 = 12 * 3600;

/// Errors from key handling, encryption, or subscription validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    #[error("invalid push subscription: {0}")]
    InvalidSubscription(&'static str),
    #[error("push payload too large ({0} bytes)")]
    PayloadTooLarge(usize),
    #[error("crypto failure: {0}")]
    Crypto(&'static str),
}

// ---------------------------------------------------------------------------
// VAPID
// ---------------------------------------------------------------------------

/// The daemon's VAPID key pair (ECDSA P-256), stored as PKCS#8 in
/// `<data_dir>/remote/vapid.pk8` (`0o600`).
pub struct VapidKey {
    pair: EcdsaKeyPair,
    rng: SystemRandom,
}

impl std::fmt::Debug for VapidKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VapidKey")
            .field("public_key", &self.public_key_b64url())
            .finish_non_exhaustive()
    }
}

impl VapidKey {
    /// Generates a fresh key pair; returns it with its PKCS#8 encoding.
    pub fn generate() -> Result<(Self, Vec<u8>), PushError> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| PushError::Crypto("VAPID key generation failed"))?;
        let bytes = pkcs8.as_ref().to_vec();
        Ok((Self::from_pkcs8(&bytes)?, bytes))
    }

    pub fn from_pkcs8(bytes: &[u8]) -> Result<Self, PushError> {
        let rng = SystemRandom::new();
        let pair =
            EcdsaKeyPair::from_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, bytes, &rng)
                .map_err(|_| PushError::Crypto("invalid VAPID key"))?;
        Ok(Self { pair, rng })
    }

    /// Loads the key from `path` or creates (and persists) a new one.
    pub fn load_or_create(path: &Path) -> Result<Self, PushError> {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(key) = Self::from_pkcs8(&bytes)
        {
            return Ok(key);
        }
        let (key, pkcs8) = Self::generate()?;
        if let Err(err) = hespa_engine::secure_file::write_private_file_atomic(path, &pkcs8) {
            warn!(error = %err, "failed persisting VAPID key; push subscriptions break after a restart");
        }
        Ok(key)
    }

    /// Uncompressed public key point (65 bytes).
    pub fn public_key(&self) -> &[u8] {
        self.pair.public_key().as_ref()
    }

    /// Public key as base64url (the browser's `applicationServerKey`).
    pub fn public_key_b64url(&self) -> String {
        b64url(self.public_key())
    }

    /// `Authorization` header value for a push to `endpoint` (RFC 8292 `vapid` scheme).
    pub fn authorization(
        &self,
        endpoint: &str,
        subject: &str,
        now: DateTime<Utc>,
    ) -> Result<String, PushError> {
        let audience = endpoint_origin(endpoint)
            .ok_or(PushError::InvalidSubscription("endpoint has no origin"))?;
        let header = b64url(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = serde_json::json!({
            "aud": audience,
            "exp": now.timestamp() + VAPID_JWT_TTL_SECS,
            "sub": subject,
        });
        let claims = b64url(&serde_json::to_vec(&claims).unwrap_or_default());
        let signing_input = format!("{header}.{claims}");
        let sig = self
            .pair
            .sign(&self.rng, signing_input.as_bytes())
            .map_err(|_| PushError::Crypto("VAPID signing failed"))?;
        Ok(format!(
            "vapid t={signing_input}.{}, k={}",
            b64url(sig.as_ref()),
            self.public_key_b64url()
        ))
    }
}

/// `scheme://host[:port]` of an endpoint URL.
fn endpoint_origin(endpoint: &str) -> Option<String> {
    let url = reqwest::Url::parse(endpoint).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

// ---------------------------------------------------------------------------
// RFC 8291 payload encryption
// ---------------------------------------------------------------------------

struct OkmLen(usize);

impl hkdf::KeyType for OkmLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf_expand(prk: &hkdf::Prk, info: &[u8], len: usize) -> Result<Vec<u8>, PushError> {
    let mut out = vec![0u8; len];
    prk.expand(&[info], OkmLen(len))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| PushError::Crypto("HKDF expand failed"))?;
    Ok(out)
}

/// Content encryption key and nonce derived per RFC 8291 §3.3–3.4.
fn derive_cek_and_nonce(
    ecdh_secret: &[u8],
    auth_secret: &[u8],
    ua_public: &[u8],
    as_public: &[u8],
    salt: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), PushError> {
    let prk_key = hkdf::Salt::new(hkdf::HKDF_SHA256, auth_secret).extract(ecdh_secret);
    let mut key_info = Vec::with_capacity(14 + 65 + 65);
    key_info.extend_from_slice(b"WebPush: info\0");
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(as_public);
    let ikm = hkdf_expand(&prk_key, &key_info, 32)?;

    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&ikm);
    let cek = hkdf_expand(&prk, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce = hkdf_expand(&prk, b"Content-Encoding: nonce\0", 12)?;
    Ok((cek, nonce))
}

fn seal(cek: &[u8], nonce: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, PushError> {
    let key = aead::UnboundKey::new(&aead::AES_128_GCM, cek)
        .map(aead::LessSafeKey::new)
        .map_err(|_| PushError::Crypto("invalid content encryption key"))?;
    let nonce = aead::Nonce::try_assume_unique_for_key(nonce)
        .map_err(|_| PushError::Crypto("invalid nonce"))?;
    // Single record: plaintext followed by the 0x02 last-record padding delimiter.
    let mut buf = Vec::with_capacity(plaintext.len() + 17);
    buf.extend_from_slice(plaintext);
    buf.push(0x02);
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut buf)
        .map_err(|_| PushError::Crypto("AES-GCM seal failed"))?;
    Ok(buf)
}

/// Encrypts `plaintext` for a subscription (`p256dh` = browser public key, `auth` =
/// 16-byte auth secret) into an `aes128gcm` body (RFC 8291).
pub fn encrypt_payload(
    ua_public: &[u8],
    auth_secret: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, PushError> {
    if plaintext.len() > MAX_PAYLOAD_BYTES {
        return Err(PushError::PayloadTooLarge(plaintext.len()));
    }
    if ua_public.len() != 65 || ua_public.first() != Some(&0x04) {
        return Err(PushError::InvalidSubscription(
            "p256dh must be an uncompressed P-256 point",
        ));
    }
    if auth_secret.len() != 16 {
        return Err(PushError::InvalidSubscription(
            "auth secret must be 16 bytes",
        ));
    }
    let rng = SystemRandom::new();
    let as_private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| PushError::Crypto("ephemeral key generation failed"))?;
    let as_public = as_private
        .compute_public_key()
        .map_err(|_| PushError::Crypto("ephemeral public key failed"))?;
    let as_public = as_public.as_ref().to_vec();
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, ua_public);
    let ecdh_secret = agreement::agree_ephemeral(as_private, &peer, |secret| secret.to_vec())
        .map_err(|_| PushError::InvalidSubscription("p256dh is not a valid P-256 point"))?;

    let salt = random_bytes::<16>();
    let (cek, nonce) =
        derive_cek_and_nonce(&ecdh_secret, auth_secret, ua_public, &as_public, &salt)?;
    let ciphertext = seal(&cek, &nonce, plaintext)?;

    let mut body = Vec::with_capacity(16 + 4 + 1 + 65 + ciphertext.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(u8::try_from(as_public.len()).unwrap_or(65));
    body.extend_from_slice(&as_public);
    body.extend_from_slice(&ciphertext);
    Ok(body)
}

// ---------------------------------------------------------------------------
// Subscriptions
// ---------------------------------------------------------------------------

/// A browser push subscription (`PushSubscription.toJSON()`), bound to the Web PWA
/// session that registered it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSubscription {
    pub endpoint: String,
    /// Browser public key (base64url, uncompressed P-256 point).
    pub p256dh: String,
    /// Auth secret (base64url, 16 bytes).
    pub auth: String,
    /// Public id of the Web PWA session that registered it.
    #[serde(default)]
    pub web_session_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl StoredSubscription {
    /// Validates the endpoint (HTTPS only) and key material.
    pub fn new(
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        web_session_id: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Self, PushError> {
        let endpoint = endpoint.trim();
        if endpoint.len() > 2048 {
            return Err(PushError::InvalidSubscription("endpoint too long"));
        }
        let url = reqwest::Url::parse(endpoint)
            .map_err(|_| PushError::InvalidSubscription("endpoint is not a URL"))?;
        if url.scheme() != "https" || url.host_str().is_none() {
            return Err(PushError::InvalidSubscription(
                "endpoint must be an https URL",
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(PushError::InvalidSubscription(
                "endpoint must not embed credentials",
            ));
        }
        let key = b64url_decode(p256dh.trim())
            .ok_or(PushError::InvalidSubscription("p256dh is not base64url"))?;
        if key.len() != 65 || key.first() != Some(&0x04) {
            return Err(PushError::InvalidSubscription(
                "p256dh must be an uncompressed P-256 point",
            ));
        }
        let secret = b64url_decode(auth.trim())
            .ok_or(PushError::InvalidSubscription("auth is not base64url"))?;
        if secret.len() != 16 {
            return Err(PushError::InvalidSubscription(
                "auth secret must be 16 bytes",
            ));
        }
        Ok(Self {
            endpoint: endpoint.to_owned(),
            p256dh: p256dh.trim().to_owned(),
            auth: auth.trim().to_owned(),
            web_session_id,
            created_at: now,
        })
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SubscriptionFile {
    #[serde(default)]
    subscriptions: Vec<StoredSubscription>,
}

/// Persistent subscription list (`<data_dir>/remote/push_subscriptions.json`).
#[derive(Debug)]
pub struct SubscriptionStore {
    path: PathBuf,
    inner: Mutex<Vec<StoredSubscription>>,
}

impl SubscriptionStore {
    pub fn open(path: &Path) -> Self {
        let subs = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<SubscriptionFile>(&b).ok())
            .map(|f| f.subscriptions)
            .unwrap_or_default();
        Self {
            path: path.to_path_buf(),
            inner: Mutex::new(subs),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<StoredSubscription>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn persist(&self, subs: &[StoredSubscription]) {
        let file = SubscriptionFile {
            subscriptions: subs.to_vec(),
        };
        match serde_json::to_vec_pretty(&file) {
            Ok(bytes) => {
                if let Err(err) =
                    hespa_engine::secure_file::write_private_file_atomic(&self.path, &bytes)
                {
                    warn!(error = %err, "failed persisting push subscriptions");
                }
            }
            Err(err) => warn!(error = %err, "failed serializing push subscriptions"),
        }
    }

    /// Adds or replaces (same endpoint) a subscription.
    pub fn upsert(&self, sub: StoredSubscription) {
        let mut subs = self.lock();
        subs.retain(|s| s.endpoint != sub.endpoint);
        subs.push(sub);
        if subs.len() > MAX_SUBSCRIPTIONS {
            let excess = subs.len() - MAX_SUBSCRIPTIONS;
            subs.drain(..excess);
        }
        self.persist(&subs);
    }

    /// Removes a subscription by endpoint. Returns whether one was removed.
    pub fn remove_endpoint(&self, endpoint: &str) -> bool {
        let mut subs = self.lock();
        let before = subs.len();
        subs.retain(|s| s.endpoint != endpoint.trim());
        let removed = subs.len() != before;
        if removed {
            self.persist(&subs);
        }
        removed
    }

    /// Removes every subscription of the given Web PWA session ids.
    pub fn remove_for_sessions(&self, session_ids: &[String]) {
        let mut subs = self.lock();
        let before = subs.len();
        subs.retain(|s| {
            s.web_session_id
                .as_ref()
                .is_none_or(|id| !session_ids.contains(id))
        });
        if subs.len() != before {
            self.persist(&subs);
        }
    }

    pub fn all(&self) -> Vec<StoredSubscription> {
        self.lock().clone()
    }

    pub fn count_for_session(&self, session_id: &str) -> u32 {
        let n = self
            .lock()
            .iter()
            .filter(|s| s.web_session_id.as_deref() == Some(session_id))
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

// ---------------------------------------------------------------------------
// Request building
// ---------------------------------------------------------------------------

/// A fully prepared push request (no network involved).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRequest {
    pub endpoint: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// Per-message push options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOptions {
    /// RFC 8030 `Urgency` (`very-low`, `low`, `normal`, `high`).
    pub urgency: &'static str,
    /// Seconds the push service keeps an undelivered message.
    pub ttl_secs: u32,
    /// Replaces an undelivered message with the same topic.
    pub topic: Option<String>,
}

/// Builds the encrypted request for one subscription.
pub fn build_request(
    vapid: &VapidKey,
    subject: &str,
    sub: &StoredSubscription,
    payload: &[u8],
    opts: &PushOptions,
    now: DateTime<Utc>,
) -> Result<PushRequest, PushError> {
    let ua_public = b64url_decode(&sub.p256dh)
        .ok_or(PushError::InvalidSubscription("p256dh is not base64url"))?;
    let auth =
        b64url_decode(&sub.auth).ok_or(PushError::InvalidSubscription("auth is not base64url"))?;
    let body = encrypt_payload(&ua_public, &auth, payload)?;
    let mut headers = vec![
        (
            "Authorization",
            vapid.authorization(&sub.endpoint, subject, now)?,
        ),
        ("Content-Encoding", "aes128gcm".to_owned()),
        ("Content-Type", "application/octet-stream".to_owned()),
        ("TTL", opts.ttl_secs.to_string()),
        ("Urgency", opts.urgency.to_owned()),
    ];
    // RFC 8030 topics replace an undelivered message with the same topic (max 32
    // base64url characters).
    if let Some(topic) = opts.topic.as_deref() {
        let clean: String = topic
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(32)
            .collect();
        if !clean.is_empty() {
            headers.push(("Topic", clean));
        }
    }
    Ok(PushRequest {
        endpoint: sub.endpoint.clone(),
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decrypts an `aes128gcm` body with the receiver's ephemeral key (test-only
    /// counterpart of [`encrypt_payload`]).
    fn decrypt(
        ua_private: agreement::EphemeralPrivateKey,
        ua_public: &[u8],
        auth: &[u8],
        body: &[u8],
    ) -> Vec<u8> {
        let salt = &body[..16];
        let rs = u32::from_be_bytes([body[16], body[17], body[18], body[19]]);
        assert_eq!(rs, RECORD_SIZE);
        let idlen = usize::from(body[20]);
        assert_eq!(idlen, 65);
        let as_public = &body[21..21 + idlen];
        let ciphertext = &body[21 + idlen..];
        let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, as_public);
        let ecdh = agreement::agree_ephemeral(ua_private, &peer, |s| s.to_vec()).unwrap();
        let (cek, nonce) = derive_cek_and_nonce(&ecdh, auth, ua_public, as_public, salt).unwrap();
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek).unwrap());
        let mut buf = ciphertext.to_vec();
        let plain = key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(&nonce).unwrap(),
                aead::Aad::empty(),
                &mut buf,
            )
            .unwrap();
        assert_eq!(plain.last(), Some(&0x02), "last-record delimiter");
        plain[..plain.len() - 1].to_vec()
    }

    fn browser_keys() -> (agreement::EphemeralPrivateKey, Vec<u8>, Vec<u8>) {
        let rng = SystemRandom::new();
        let private =
            agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let public = private.compute_public_key().unwrap().as_ref().to_vec();
        (private, public, random_bytes::<16>().to_vec())
    }

    #[test]
    fn payload_round_trips_through_rfc8291_encryption() {
        let (private, public, auth) = browser_keys();
        let plaintext = br#"{"title":"Hespa","body":"Allow Bash?"}"#;
        let body = encrypt_payload(&public, &auth, plaintext).unwrap();
        assert_eq!(body.len(), 16 + 4 + 1 + 65 + plaintext.len() + 1 + 16);
        assert_eq!(decrypt(private, &public, &auth, &body), plaintext);
    }

    #[test]
    fn encryption_rejects_bad_keys_and_oversized_payloads() {
        let (_, public, auth) = browser_keys();
        assert!(matches!(
            encrypt_payload(&public[..64], &auth, b"x"),
            Err(PushError::InvalidSubscription(_))
        ));
        assert!(matches!(
            encrypt_payload(&public, &auth[..8], b"x"),
            Err(PushError::InvalidSubscription(_))
        ));
        assert!(matches!(
            encrypt_payload(&public, &auth, &vec![b'a'; MAX_PAYLOAD_BYTES + 1]),
            Err(PushError::PayloadTooLarge(_))
        ));
    }

    #[test]
    fn vapid_jwt_is_a_valid_es256_signature_for_the_endpoint_origin() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vapid.pk8");
        let key = VapidKey::load_or_create(&path).unwrap();
        // Persisted and reloaded unchanged.
        let again = VapidKey::load_or_create(&path).unwrap();
        assert_eq!(key.public_key(), again.public_key());
        assert_eq!(key.public_key().len(), 65);

        let now = Utc::now();
        let auth = key
            .authorization(
                "https://push.example.net:8443/send/abc?x=1",
                "mailto:ops@example.org",
                now,
            )
            .unwrap();
        let rest = auth.strip_prefix("vapid t=").unwrap();
        let (jwt, k) = rest.split_once(", k=").unwrap();
        assert_eq!(k, key.public_key_b64url());

        let mut parts = jwt.split('.');
        let (h, c, s) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        let header: serde_json::Value = serde_json::from_slice(&b64url_decode(h).unwrap()).unwrap();
        assert_eq!(header["alg"], "ES256");
        let claims: serde_json::Value = serde_json::from_slice(&b64url_decode(c).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://push.example.net:8443");
        assert_eq!(claims["sub"], "mailto:ops@example.org");
        assert_eq!(claims["exp"], now.timestamp() + VAPID_JWT_TTL_SECS);

        let public = signature::UnparsedPublicKey::new(
            &signature::ECDSA_P256_SHA256_FIXED,
            key.public_key(),
        );
        let sig = b64url_decode(s).unwrap();
        assert_eq!(sig.len(), 64);
        public.verify(format!("{h}.{c}").as_bytes(), &sig).unwrap();
    }

    #[test]
    fn push_request_carries_rfc8030_headers_and_encrypted_body() {
        let (private, public, auth) = browser_keys();
        let (vapid, _) = VapidKey::generate().unwrap();
        let now = Utc::now();
        let sub = StoredSubscription::new(
            "https://fcm.googleapis.com/fcm/send/xyz",
            &b64url(&public),
            &b64url(&auth),
            Some("abcd1234".to_owned()),
            now,
        )
        .unwrap();
        let req = build_request(
            &vapid,
            DEFAULT_VAPID_SUBJECT,
            &sub,
            b"hello",
            &PushOptions {
                urgency: "high",
                ttl_secs: 3600,
                topic: Some("prompt:9f2c-req/1".to_owned()),
            },
            now,
        )
        .unwrap();
        let header = |name: &str| {
            req.headers
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(header("Content-Encoding").as_deref(), Some("aes128gcm"));
        assert_eq!(header("TTL").as_deref(), Some("3600"));
        assert_eq!(header("Urgency").as_deref(), Some("high"));
        assert_eq!(header("Topic").as_deref(), Some("prompt9f2c-req1"));
        assert!(header("Authorization").unwrap().starts_with("vapid t="));
        assert_eq!(decrypt(private, &public, &auth, &req.body), b"hello");
    }

    #[test]
    fn subscriptions_require_https_and_valid_keys_and_follow_sessions() {
        let (_, public, auth) = browser_keys();
        let now = Utc::now();
        let p = b64url(&public);
        let a = b64url(&auth);
        assert!(StoredSubscription::new("http://push.example/x", &p, &a, None, now).is_err());
        assert!(StoredSubscription::new("https://u:p@push.example/x", &p, &a, None, now).is_err());
        assert!(StoredSubscription::new("https://push.example/x", "AAAA", &a, None, now).is_err());
        assert!(StoredSubscription::new("https://push.example/x", &p, "AAAA", None, now).is_err());

        let dir = tempfile::tempdir().unwrap();
        let store = SubscriptionStore::open(&dir.path().join("push_subscriptions.json"));
        let s1 = StoredSubscription::new("https://push.example/1", &p, &a, Some("s1".into()), now)
            .unwrap();
        let s2 = StoredSubscription::new("https://push.example/2", &p, &a, Some("s2".into()), now)
            .unwrap();
        store.upsert(s1.clone());
        store.upsert(s1);
        store.upsert(s2);
        assert_eq!(store.len(), 2);
        assert_eq!(store.count_for_session("s1"), 1);
        store.remove_for_sessions(&["s1".to_owned()]);
        assert_eq!(store.len(), 1);
        let reloaded = SubscriptionStore::open(&dir.path().join("push_subscriptions.json"));
        assert_eq!(reloaded.len(), 1);
        assert!(reloaded.remove_endpoint("https://push.example/2"));
        assert_eq!(reloaded.len(), 0);
    }
}
