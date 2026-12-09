//! Claude Code CLI version pinning and capability compatibility checks.
//!
//! Verifies that a `claude` binary exposes all required untouched `stream-json`
//! flags and checks authentication readiness via `claude auth status --json`
//! without ever reading OS keychains or raw credentials.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::EngineError;
use crate::env::EnvProfile;
use crate::util::{output_with_busy_retry, read_binary_version};
use hespa_proto::EngineKind;

/// Recommended Claude Code CLI version verified against Hespa's golden fixtures.
const RECOMMENDED_PINNED_VERSION: &str = "2.1.336";

/// Required CLI flags that must be advertised by `claude --help`.
const REQUIRED_HELP_FLAGS: &[&str] = &[
    "--input-format",
    "--output-format",
    "--include-partial-messages",
    "--setting-sources",
    "--mcp-config",
    "--resume",
    "--session-id",
];

/// Accepted permission-prompt CLI flags (at least one must be advertised by `--help`).
const PERMISSION_PROMPT_FLAGS: &[&str] = &["--permission-prompt-tool", "--permission-prompts"];

/// Returns the recommended pinned Claude Code version prefix.
pub const fn recommended_pinned_version() -> &'static str {
    RECOMMENDED_PINNED_VERSION
}

/// Compatibility and readiness report for a Claude Code CLI binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityReport {
    pub binary_path: String,
    pub detected_version: String,
    pub pinned_version: Option<String>,
    pub version_ok: bool,
    pub stream_json_supported: bool,
    pub logged_in: bool,
    pub auth_method: Option<String>,
    pub subscription_type: Option<String>,
    pub warnings: Vec<String>,
}

/// Verifies Claude Code CLI version pinning, required `stream-json` flags via
/// `--help`, and login state via `claude auth status --json`.
///
/// Never reads OS keychains, credential files, or raw API tokens.
pub async fn verify_claude_compatibility(
    binary: &str,
    pinned: Option<&str>,
) -> Result<CompatibilityReport, EngineError> {
    let mut warnings = Vec::new();

    // 1. Check `--version`
    let detected_version = read_binary_version(binary, EngineKind::ClaudeCode).await?;

    let pinned_clean = pinned
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let version_ok = match &pinned_clean {
        Some(prefix) => {
            let matches = detected_version.starts_with(prefix);
            if !matches {
                warnings.push(format!(
                    "Detected Claude Code version `{detected_version}` does not match pinned prefix `{prefix}`"
                ));
            }
            matches
        }
        None => true,
    };

    // 2. Inspect `--help` for required untouched-CLI flags
    let mut help_cmd = Command::new(binary);
    help_cmd.arg("--help");
    crate::env::apply_filtered_env(&mut help_cmd, EnvProfile::Engine(EngineKind::ClaudeCode));
    help_cmd.env("DISABLE_AUTOUPDATER", "1");
    let help_out = output_with_busy_retry(&mut help_cmd)
        .await
        .map_err(|source| EngineError::Spawn {
            binary: binary.to_owned(),
            source,
        })?;

    let stream_json_supported = if help_out.status.success() {
        let mut help_text = String::from_utf8_lossy(&help_out.stdout).into_owned();
        if !help_out.stderr.is_empty() {
            help_text.push('\n');
            help_text.push_str(&String::from_utf8_lossy(&help_out.stderr));
        }
        let missing = find_missing_help_flags(&help_text);
        if missing.is_empty() {
            true
        } else {
            for flag in missing {
                warnings.push(format!("Required CLI flag `{flag}` not found in `--help`"));
            }
            false
        }
    } else {
        warnings.push(format!(
            "`{binary} --help` exited with status {}",
            help_out.status
        ));
        false
    };

    // 3. Check `claude auth status --json` without touching keychains or tokens
    let mut auth_cmd = Command::new(binary);
    auth_cmd.args(["auth", "status", "--json"]);
    crate::env::apply_filtered_env(&mut auth_cmd, EnvProfile::Engine(EngineKind::ClaudeCode));
    auth_cmd.env("DISABLE_AUTOUPDATER", "1");
    let auth_out = output_with_busy_retry(&mut auth_cmd)
        .await
        .map_err(|source| EngineError::Spawn {
            binary: binary.to_owned(),
            source,
        })?;

    let auth_raw = String::from_utf8_lossy(&auth_out.stdout);
    let (logged_in, auth_method, subscription_type, auth_warning) =
        parse_auth_status_json(auth_raw.trim(), auth_out.status.success());
    if let Some(w) = auth_warning {
        warnings.push(w);
    }

    Ok(CompatibilityReport {
        binary_path: binary.to_owned(),
        detected_version,
        pinned_version: pinned_clean,
        version_ok,
        stream_json_supported,
        logged_in,
        auth_method,
        subscription_type,
        warnings,
    })
}

/// Returns a list of required CLI flags absent from `--help` output.
pub(crate) fn find_missing_help_flags(help_text: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for flag in REQUIRED_HELP_FLAGS {
        if !help_text.contains(flag) {
            missing.push((*flag).to_owned());
        }
    }
    if !PERMISSION_PROMPT_FLAGS
        .iter()
        .any(|flag| help_text.contains(flag))
    {
        missing.push(PERMISSION_PROMPT_FLAGS.join(" | "));
    }
    missing
}

/// Parses `claude auth status --json` output without accessing any secrets.
pub(crate) fn parse_auth_status_json(
    raw: &str,
    exit_ok: bool,
) -> (bool, Option<String>, Option<String>, Option<String>) {
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        let msg = if exit_ok {
            "Failed to parse JSON from `claude auth status --json`".to_owned()
        } else {
            "`claude auth status --json` failed and returned non-JSON output".to_owned()
        };
        return (false, None, None, Some(msg));
    };

    let logged_in = parsed
        .get("loggedIn")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let auth_method = parsed
        .get("authMethod")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let subscription_type = parsed
        .get("subscriptionType")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let warning = if logged_in {
        None
    } else {
        Some(
            "Claude Code CLI is not logged in (run `claude auth login` or use an explicit API key auth mode)"
                .to_owned(),
        )
    };

    (logged_in, auth_method, subscription_type, warning)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommended_pin_matches_golden_fixture_version() {
        assert_eq!(recommended_pinned_version(), "2.1.336");
    }

    #[test]
    fn help_flag_checker_accepts_both_permission_prompt_spellings() {
        let base = "--input-format --output-format --include-partial-messages --setting-sources --mcp-config --resume --session-id";
        assert!(find_missing_help_flags(&format!("{base} --permission-prompt-tool")).is_empty());
        assert!(find_missing_help_flags(&format!("{base} --permission-prompts")).is_empty());

        let missing = find_missing_help_flags(base);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("--permission-prompt-tool"));
    }

    #[test]
    fn help_flag_checker_reports_missing_stream_flags() {
        let missing = find_missing_help_flags("--input-format --resume");
        assert!(missing.contains(&"--output-format".to_owned()));
        assert!(missing.contains(&"--include-partial-messages".to_owned()));
        assert!(missing.contains(&"--setting-sources".to_owned()));
        assert!(missing.contains(&"--mcp-config".to_owned()));
        assert!(missing.contains(&"--session-id".to_owned()));
    }

    #[test]
    fn parse_auth_status_extracts_public_fields_only() {
        let raw = r#"{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"max"}"#;
        let (logged_in, method, sub, warning) = parse_auth_status_json(raw, true);
        assert!(logged_in);
        assert_eq!(method.as_deref(), Some("claude.ai"));
        assert_eq!(sub.as_deref(), Some("max"));
        assert!(warning.is_none());

        let logged_out = r#"{"loggedIn":false}"#;
        let (logged_in, _, _, warning) = parse_auth_status_json(logged_out, false);
        assert!(!logged_in);
        assert!(warning.is_some());
    }
}
