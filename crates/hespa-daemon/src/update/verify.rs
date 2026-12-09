//! Supply-chain verification: minisign signature over `SHA256SUMS.txt`,
//! archive SHA-256, and extraction of only the `hespa` binary.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path};

use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

use super::UpdateError;

/// Name of the checksum manifest attached to every release.
pub const SUMS_ASSET: &str = "SHA256SUMS.txt";
/// Name of the detached minisign signature of [`SUMS_ASSET`].
pub const SIG_ASSET: &str = "SHA256SUMS.txt.minisig";

/// Verifies the minisign signature of `sums` against `public_key_b64`.
///
/// Only prehashed (non-legacy) signatures are accepted.
pub fn verify_signature(
    sums: &[u8],
    signature_text: &str,
    public_key_b64: &str,
) -> Result<(), UpdateError> {
    let pk = PublicKey::from_base64(public_key_b64)
        .map_err(|e| UpdateError::Signature(format!("invalid embedded public key: {e}")))?;
    let sig = Signature::decode(signature_text)
        .map_err(|e| UpdateError::Signature(format!("malformed signature file: {e}")))?;
    pk.verify(sums, &sig, false)
        .map_err(|e| UpdateError::Signature(e.to_string()))
}

/// Parses `sha256sum`-style lines (`<hex>  <name>` or `<hex> *<name>`).
#[must_use]
pub fn parse_checksums(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((hash, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let name = rest.trim_start().trim_start_matches('*').trim();
        if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) && !name.is_empty() {
            out.insert(name.to_owned(), hash.to_ascii_lowercase());
        }
    }
    out
}

/// Lowercase hex SHA-256 digest of `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Checks `archive` against the entry for `archive_name` in a verified checksum manifest.
pub fn verify_archive_checksum(
    sums_text: &str,
    archive_name: &str,
    archive: &[u8],
) -> Result<(), UpdateError> {
    let sums = parse_checksums(sums_text);
    let expected = sums.get(archive_name).ok_or_else(|| {
        UpdateError::Checksum(format!("{archive_name} is not listed in {SUMS_ASSET}"))
    })?;
    let actual = sha256_hex(archive);
    if &actual != expected {
        return Err(UpdateError::Checksum(format!(
            "{archive_name}: expected {expected}, got {actual}"
        )));
    }
    Ok(())
}

/// Extracts only the top-level regular file named `hespa` from a `.tar.gz` archive
/// into `dest` (mode `0755`). Every other entry is ignored; nothing else is written.
pub fn extract_hespa_binary(
    archive: &[u8],
    dest: &Path,
    max_bytes: u64,
) -> Result<(), UpdateError> {
    let decoder = flate2::read::GzDecoder::new(archive);
    let mut tar = tar::Archive::new(decoder);
    let entries = tar
        .entries()
        .map_err(|e| UpdateError::Archive(e.to_string()))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| UpdateError::Archive(e.to_string()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| UpdateError::Archive(e.to_string()))?
            .into_owned();
        if !is_top_level_hespa(&path) {
            continue;
        }
        if entry.size() > max_bytes {
            return Err(UpdateError::TooLarge { limit: max_bytes });
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = dest.with_extension("partial");
        let result = (|| -> Result<(), UpdateError> {
            let mut out = fs::File::create(&tmp)?;
            let mut limited = (&mut entry).take(max_bytes.saturating_add(1));
            let copied = std::io::copy(&mut limited, &mut out)?;
            if copied > max_bytes {
                return Err(UpdateError::TooLarge { limit: max_bytes });
            }
            out.flush()?;
            out.sync_all()?;
            set_executable(&tmp)?;
            fs::rename(&tmp, dest)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        return result;
    }
    Err(UpdateError::Archive(
        "archive does not contain a top-level `hespa` binary".to_owned(),
    ))
}

fn is_top_level_hespa(path: &Path) -> bool {
    let mut normal = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir));
    matches!(
        (normal.next(), normal.next()),
        (Some(Component::Normal(name)), None) if name == "hespa"
    )
}

/// Marks a file `0755` (no-op on non-Unix platforms).
pub fn set_executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Returns `true` when `hespa --version` output (`hespa 1.2.3`) reports `expected`.
#[must_use]
pub fn version_output_matches(output: &str, expected: &str) -> bool {
    output
        .split_whitespace()
        .any(|tok| tok.trim_start_matches('v') == expected)
}
