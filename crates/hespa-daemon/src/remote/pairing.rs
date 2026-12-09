//! One-time pairing codes: short-lived, single-use codes a phone exchanges for a Web PWA
//! session cookie (`hespa pair`, TUI and Web QR dialogs). Codes live only in memory.

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use hespa_proto::remote::{DEFAULT_PAIRING_TTL_SECS, MAX_PAIRING_TTL_SECS};

use super::random_bytes;

/// Crockford base32 alphabet (no I, L, O, U): easy to read and type on a phone.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Code length in characters (40 bits).
pub const CODE_LEN: usize = 8;

/// Most codes that may be outstanding at once (oldest dropped first).
const MAX_OUTSTANDING: usize = 5;

/// Failed redemptions tolerated before every outstanding code is invalidated.
const MAX_FAILED_ATTEMPTS: u32 = 10;

/// Why a pairing code could not be redeemed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingError {
    /// Unknown, already used, or never issued.
    Invalid,
    /// Issued but past its lifetime.
    Expired,
    /// Too many wrong codes: all outstanding codes were invalidated.
    Locked,
}

impl PairingError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Invalid => "invalid_code",
            Self::Expired => "expired_code",
            Self::Locked => "too_many_attempts",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::Invalid => {
                "This pairing code is not valid or was already used. Create a new one with `hespa pair`, the TUI `/pair` command or Web settings → Devices."
            }
            Self::Expired => {
                "This pairing code has expired. Create a new one with `hespa pair`, the TUI `/pair` command or Web settings → Devices."
            }
            Self::Locked => {
                "Too many wrong pairing codes. All open codes were cancelled; create a new one with `hespa pair`."
            }
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    codes: HashMap<String, DateTime<Utc>>,
    failed: u32,
}

/// In-memory store of outstanding pairing codes.
#[derive(Debug, Default)]
pub struct PairingStore {
    inner: Mutex<Inner>,
}

impl PairingStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Issues a new code valid for `ttl_secs` (default 300 s, clamped to 30–900 s).
    pub fn create(&self, ttl_secs: Option<u64>, now: DateTime<Utc>) -> (String, DateTime<Utc>) {
        let ttl = ttl_secs
            .unwrap_or(DEFAULT_PAIRING_TTL_SECS)
            .clamp(30, MAX_PAIRING_TTL_SECS);
        let code = random_code();
        let expires_at = now + Duration::seconds(i64::try_from(ttl).unwrap_or(300));
        let mut inner = self.lock();
        inner.codes.retain(|_, exp| *exp > now);
        while inner.codes.len() >= MAX_OUTSTANDING {
            let Some(oldest) = inner
                .codes
                .iter()
                .min_by_key(|(_, exp)| **exp)
                .map(|(c, _)| c.clone())
            else {
                break;
            };
            inner.codes.remove(&oldest);
        }
        inner.codes.insert(code.clone(), expires_at);
        inner.failed = 0;
        (code, expires_at)
    }

    /// Redeems `input` (case-insensitive; dashes and spaces ignored). A code works once.
    pub fn redeem(&self, input: &str, now: DateTime<Utc>) -> Result<(), PairingError> {
        let code = normalize_code(input);
        let mut inner = self.lock();
        if inner.failed >= MAX_FAILED_ATTEMPTS {
            return Err(PairingError::Locked);
        }
        match inner.codes.remove(&code) {
            Some(expires_at) if expires_at > now => {
                inner.failed = 0;
                Ok(())
            }
            Some(_) => Err(PairingError::Expired),
            None => {
                inner.failed += 1;
                if inner.failed >= MAX_FAILED_ATTEMPTS {
                    inner.codes.clear();
                    return Err(PairingError::Locked);
                }
                Err(PairingError::Invalid)
            }
        }
    }
}

fn random_code() -> String {
    random_bytes::<CODE_LEN>()
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(b & 0x1f)]))
        .collect()
}

/// Uppercases, drops separators and maps look-alikes (`O`→`0`, `I`/`L`→`1`).
pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '_'))
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .take(32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_single_use() {
        let store = PairingStore::default();
        let now = Utc::now();
        let (code, expires_at) = store.create(None, now);
        assert_eq!(code.len(), CODE_LEN);
        assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
        assert_eq!(expires_at, now + Duration::seconds(300));
        assert_eq!(store.redeem(&code, now), Ok(()));
        assert_eq!(store.redeem(&code, now), Err(PairingError::Invalid));
    }

    #[test]
    fn codes_expire_after_their_ttl() {
        let store = PairingStore::default();
        let now = Utc::now();
        let (code, _) = store.create(Some(60), now);
        assert_eq!(
            store.redeem(&code, now + Duration::seconds(61)),
            Err(PairingError::Expired)
        );
        // Expired codes are consumed as well.
        assert_eq!(store.redeem(&code, now), Err(PairingError::Invalid));

        // TTL is clamped to the allowed range.
        let (_, exp) = store.create(Some(86_400), now);
        assert_eq!(exp, now + Duration::seconds(900));
        let (_, exp) = store.create(Some(1), now);
        assert_eq!(exp, now + Duration::seconds(30));
    }

    #[test]
    fn redemption_is_forgiving_about_formatting() {
        let store = PairingStore::default();
        let now = Utc::now();
        let (code, _) = store.create(None, now);
        let typed = format!("{}-{}", &code[..4], &code[4..]).to_ascii_lowercase();
        assert_eq!(store.redeem(&typed, now), Ok(()));
        assert_eq!(normalize_code("abcd-efol"), "ABCDEF01");
    }

    #[test]
    fn too_many_wrong_codes_cancel_all_outstanding_codes() {
        let store = PairingStore::default();
        let now = Utc::now();
        let (code, _) = store.create(None, now);
        for _ in 0..MAX_FAILED_ATTEMPTS - 1 {
            assert_eq!(store.redeem("ZZZZZZZZ", now), Err(PairingError::Invalid));
        }
        assert_eq!(store.redeem("ZZZZZZZZ", now), Err(PairingError::Locked));
        assert_eq!(store.redeem(&code, now), Err(PairingError::Locked));
        // A fresh code resets the lock.
        let (fresh, _) = store.create(None, now);
        assert_eq!(store.redeem(&fresh, now), Ok(()));
    }

    #[test]
    fn outstanding_codes_are_bounded() {
        let store = PairingStore::default();
        let now = Utc::now();
        let first = store.create(None, now).0;
        for i in 1..=MAX_OUTSTANDING {
            store.create(None, now + Duration::seconds(i64::try_from(i).unwrap()));
        }
        assert_eq!(store.redeem(&first, now), Err(PairingError::Invalid));
    }
}
