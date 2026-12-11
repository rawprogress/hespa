//! Built-in ACP agent presets and runtime detection on `PATH`.
//!
//! Each preset names a binary and the arguments that start its ACP stdio server. The
//! invocations were verified against the agents' own sources/help output:
//!
//! - `gemini --acp` (Gemini CLI; older releases only know `--experimental-acp`, picked
//!   from `gemini --help`),
//! - `agy acp` (Google Antigravity CLI),
//! - `opencode acp` (OpenCode),
//! - `goose acp` (Goose).

use std::time::Duration;

use hespa_proto::EngineKind;
use tokio::process::Command;

use crate::env::EnvProfile;
use crate::util::{binary_exists_on_path, output_with_busy_retry};

/// Variable carrying an endpoint bot's API key into OpenCode. The per-bot OpenCode config
/// Hespa generates references it as `{env:HESPA_ENDPOINT_API_KEY}`, so the key never
/// appears in a file or on the command line.
pub const OPENCODE_ENDPOINT_KEY_VAR: &str = "HESPA_ENDPOINT_API_KEY";

/// Set (to the server name) in the launch environment when the generated OpenCode
/// profile already defines Hespa's MCP server (with Code Mode off, so its tools are
/// called directly); the ACP `mcpServers` list then leaves that server out.
pub const PROFILE_MCP_SERVER_ENV: &str = "HESPA_PROFILE_MCP_SERVER";

/// Upper bound for one `--help` / `--version` probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// A built-in ACP agent preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpPreset {
    pub name: &'static str,
    pub display_name: &'static str,
    pub binary: &'static str,
    /// Default ACP arguments (used when `--help` gives no better answer).
    pub args: &'static [&'static str],
    /// Daemon environment prefixes the agent reads its own configuration/auth from.
    pub env_prefixes: &'static [&'static str],
    /// Variable the agent reads an API key from (bot auth mode `api_key`).
    pub api_key_var: Option<&'static str>,
    /// Variable the agent reads a custom API base URL from (bot auth mode `custom_endpoint`).
    pub base_url_var: Option<&'static str>,
    /// Variable that receives the key in auth mode `custom_endpoint` when it differs from
    /// `api_key_var` (OpenCode endpoint bots read it through their generated config).
    pub endpoint_key_var: Option<&'static str>,
    /// How ACP support shows up in `--help`.
    detect: Detect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detect {
    /// `--acp` flag, falling back to the deprecated `--experimental-acp`.
    GeminiFlag,
    /// An `acp` subcommand.
    Subcommand,
}

/// All built-in presets.
pub const PRESETS: &[AcpPreset] = &[
    AcpPreset {
        name: "gemini",
        display_name: "Gemini CLI",
        binary: "gemini",
        args: &["--acp"],
        env_prefixes: &["GEMINI_", "GOOGLE_"],
        api_key_var: Some("GEMINI_API_KEY"),
        base_url_var: Some("GOOGLE_GEMINI_BASE_URL"),
        endpoint_key_var: None,
        detect: Detect::GeminiFlag,
    },
    AcpPreset {
        name: "agy",
        display_name: "Antigravity CLI",
        binary: "agy",
        args: &["acp"],
        env_prefixes: &["GEMINI_", "GOOGLE_"],
        api_key_var: Some("GEMINI_API_KEY"),
        base_url_var: None,
        endpoint_key_var: None,
        detect: Detect::Subcommand,
    },
    AcpPreset {
        name: "opencode",
        display_name: "OpenCode",
        binary: "opencode",
        args: &["acp"],
        env_prefixes: &["OPENCODE_"],
        api_key_var: None,
        base_url_var: None,
        // Read by the endpoint provider of the Hespa-generated OpenCode config.
        endpoint_key_var: Some(OPENCODE_ENDPOINT_KEY_VAR),
        detect: Detect::Subcommand,
    },
    AcpPreset {
        name: "goose",
        display_name: "Goose",
        binary: "goose",
        args: &["acp"],
        env_prefixes: &["GOOSE_"],
        api_key_var: None,
        base_url_var: None,
        endpoint_key_var: None,
        detect: Detect::Subcommand,
    },
];

/// Finds a preset by name (case-insensitive; `antigravity` and `gemini-cli` are aliases).
pub fn find_preset(name: &str) -> Option<&'static AcpPreset> {
    let norm = name.trim().to_ascii_lowercase();
    let norm = match norm.as_str() {
        "antigravity" | "antigravity-cli" | "antigravity_cli" => "agy",
        "gemini-cli" | "gemini_cli" => "gemini",
        other => other,
    };
    PRESETS.iter().find(|p| p.name == norm)
}

/// The preset whose binary matches `command`'s file name (so a custom command line such
/// as `/opt/bin/gemini --acp` still inherits Gemini's environment allowlist).
pub fn preset_for_command(command: &str) -> Option<&'static AcpPreset> {
    let file = std::path::Path::new(command.trim())
        .file_name()
        .and_then(|f| f.to_str())?;
    PRESETS.iter().find(|p| p.binary == file)
}

/// The preset that backs a native engine kind when it runs over ACP.
pub fn preset_for_engine(engine: EngineKind) -> Option<&'static AcpPreset> {
    match engine {
        EngineKind::Gemini => find_preset("gemini"),
        EngineKind::Antigravity => find_preset("agy"),
        _ => None,
    }
}

/// Whether `text` contains `flag` as a whole word (not as a prefix of a longer flag).
fn has_flag(text: &str, flag: &str) -> bool {
    text.match_indices(flag).any(|(idx, _)| {
        let before = text[..idx].chars().next_back();
        let after = text[idx + flag.len()..].chars().next();
        let boundary = |c: Option<char>| {
            c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        };
        boundary(before) && boundary(after)
    })
}

/// Picks the ACP arguments for `preset` from its `--help` output, or `None` when the
/// installed version shows no ACP support.
pub fn acp_args_from_help(preset: &AcpPreset, help: &str) -> Option<Vec<String>> {
    match preset.detect {
        Detect::GeminiFlag => {
            if has_flag(help, "--acp") {
                Some(vec!["--acp".to_owned()])
            } else if has_flag(help, "--experimental-acp") {
                Some(vec!["--experimental-acp".to_owned()])
            } else {
                None
            }
        }
        Detect::Subcommand => {
            has_flag(help, "acp").then(|| preset.args.iter().map(|a| (*a).to_owned()).collect())
        }
    }
}

async fn run_probe(binary: &str, args: &[&str], preset: &AcpPreset) -> Option<String> {
    let mut cmd = Command::new(binary);
    cmd.args(args).kill_on_drop(true);
    crate::env::apply_filtered_env(&mut cmd, EnvProfile::Engine(EngineKind::Acp));
    crate::env::inherit_prefixes(&mut cmd, preset.env_prefixes);
    let output = tokio::time::timeout(PROBE_TIMEOUT, output_with_busy_retry(&mut cmd))
        .await
        .ok()?
        .ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some(text)
}

/// Probes `binary` (defaults to the preset binary) for ACP support: the ACP arguments
/// and the reported version. `None` when the binary is missing or shows no ACP support.
pub async fn probe_preset(
    preset: &AcpPreset,
    binary: Option<&str>,
) -> Option<(Vec<String>, Option<String>)> {
    let binary = binary.unwrap_or(preset.binary);
    if !binary_exists_on_path(binary) {
        return None;
    }
    let help = run_probe(binary, &["--help"], preset).await?;
    let args = acp_args_from_help(preset, &help)?;
    let version = run_probe(binary, &["--version"], preset)
        .await
        .and_then(|v| {
            v.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned)
        });
    Some((args, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_presets_and_aliases() {
        assert_eq!(find_preset("Gemini").map(|p| p.binary), Some("gemini"));
        assert_eq!(find_preset("antigravity").map(|p| p.name), Some("agy"));
        assert_eq!(find_preset("opencode").map(|p| p.args), Some(&["acp"][..]));
        assert_eq!(find_preset("goose").map(|p| p.args), Some(&["acp"][..]));
        assert!(find_preset("unknown").is_none());
        assert_eq!(
            preset_for_command("/opt/bin/gemini").map(|p| p.name),
            Some("gemini")
        );
        assert!(preset_for_command("my-agent").is_none());
        assert_eq!(
            preset_for_engine(EngineKind::Antigravity).map(|p| p.name),
            Some("agy")
        );
        assert!(preset_for_engine(EngineKind::Codex).is_none());
    }

    #[test]
    fn detects_acp_arguments_from_help_output() {
        let Some(gemini) = find_preset("gemini") else {
            panic!("gemini preset");
        };
        let new_help = "  --acp  Starts the agent in ACP mode\n  --experimental-acp  (deprecated)";
        assert_eq!(
            acp_args_from_help(gemini, new_help),
            Some(vec!["--acp".to_owned()])
        );
        let old_help = "  --experimental-acp  Starts the agent in ACP mode";
        assert_eq!(
            acp_args_from_help(gemini, old_help),
            Some(vec!["--experimental-acp".to_owned()])
        );
        assert_eq!(acp_args_from_help(gemini, "  --yolo  approve all"), None);

        let Some(agy) = find_preset("agy") else {
            panic!("agy preset");
        };
        // Excerpt of `agy --help` 1.5.27.
        let agy_help = "Available subcommands:\n  acp             Start the Agent Client Protocol (ACP) stdio server\n  agent  List";
        assert_eq!(
            acp_args_from_help(agy, agy_help),
            Some(vec!["acp".to_owned()])
        );
        assert_eq!(acp_args_from_help(agy, "  --acpx  nope\n  backpack"), None);
    }

    #[tokio::test]
    async fn missing_binaries_are_reported_unavailable() {
        let Some(preset) = find_preset("opencode") else {
            panic!("opencode preset");
        };
        assert!(
            probe_preset(preset, Some("/nonexistent/opencode-xyz"))
                .await
                .is_none()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probes_fake_binaries_for_acp_support() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("gemini");
        std::fs::write(
            &fake,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 0.40.1; else echo '  --experimental-acp  ACP mode'; fi\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let Some(preset) = find_preset("gemini") else {
            panic!("gemini preset");
        };
        let probed = probe_preset(preset, Some(&fake.to_string_lossy())).await;
        assert_eq!(
            probed,
            Some((
                vec!["--experimental-acp".to_owned()],
                Some("0.40.1".to_owned())
            ))
        );
    }
}

/// Variable OpenCode reads inline configuration from; it is merged over every other
/// configuration source.
pub const OPENCODE_CONFIG_CONTENT_VAR: &str = "OPENCODE_CONFIG_CONTENT";

/// OpenCode tool permissions Hespa sets to `ask`. OpenCode allows edits and shell
/// commands by default; with `ask` it sends `session/request_permission`, which Hespa
/// answers per the bot's permission mode (prompt in `manual`, allow in `bypass`, deny in
/// `dontAsk`), like for every other engine.
const OPENCODE_ASK_PERMISSIONS: &[&str] = &["edit", "bash", "webfetch"];

/// Inline OpenCode configuration for a Hespa session: `permission` set to `ask` (see
/// [`OPENCODE_ASK_PERMISSIONS`]) and, when `hespa_mcp_url` is given, Hespa's MCP server
/// with Code Mode off, so its tools are offered and reported by name instead of behind
/// OpenCode's `execute` tool. The Bearer token is read from `token_env` by OpenCode
/// (`{env:…}`), never written into the value. `existing` (the user's own
/// `OPENCODE_CONFIG_CONTENT`) is kept; Hespa's keys win.
pub fn opencode_inline_config(
    existing: Option<&str>,
    hespa_mcp: Option<(&str, &str, &str)>,
) -> String {
    let mut root = existing
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    let Some(obj) = root.as_object_mut() else {
        return String::new();
    };
    let permission = obj
        .entry("permission")
        .or_insert_with(|| serde_json::json!({}));
    if !permission.is_object() {
        *permission = serde_json::json!({});
    }
    if let Some(perms) = permission.as_object_mut() {
        for key in OPENCODE_ASK_PERMISSIONS {
            perms.insert((*key).to_owned(), serde_json::json!("ask"));
        }
    }
    if let Some((name, url, token_env)) = hespa_mcp {
        let mcp = obj.entry("mcp").or_insert_with(|| serde_json::json!({}));
        if !mcp.is_object() {
            *mcp = serde_json::json!({});
        }
        if let Some(servers) = mcp.as_object_mut() {
            servers.insert(
                name.to_owned(),
                serde_json::json!({
                    "type": "remote",
                    "url": url,
                    "headers": { "Authorization": format!("Bearer {{env:{token_env}}}") },
                    "oauth": false,
                    "codemode": false,
                }),
            );
        }
    }
    root.to_string()
}

#[cfg(test)]
mod opencode_config_tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn inline_config_asks_for_edits_and_shell_and_adds_hespa_without_code_mode() {
        let raw = opencode_inline_config(
            None,
            Some((
                "hespa",
                "http://127.0.0.1:7420/mcp",
                "HESPA_MCP_BEARER_TOKEN",
            )),
        );
        let v: Value = serde_json::from_str(&raw).unwrap_or_default();
        assert_eq!(v["permission"]["edit"], "ask");
        assert_eq!(v["permission"]["bash"], "ask");
        assert_eq!(v["permission"]["webfetch"], "ask");
        assert_eq!(v["mcp"]["hespa"]["codemode"], false);
        assert_eq!(v["mcp"]["hespa"]["url"], "http://127.0.0.1:7420/mcp");
        assert_eq!(
            v["mcp"]["hespa"]["headers"]["Authorization"],
            "Bearer {env:HESPA_MCP_BEARER_TOKEN}"
        );
        assert!(!raw.contains("secret"));
    }

    #[test]
    fn inline_config_keeps_the_users_own_content() {
        let user = json!({"theme": "x", "permission": {"read": "deny", "edit": "allow"},
                          "mcp": {"docs": {"type": "local"}}})
        .to_string();
        let raw = opencode_inline_config(Some(&user), None);
        let v: Value = serde_json::from_str(&raw).unwrap_or_default();
        assert_eq!(v["theme"], "x");
        assert_eq!(v["permission"]["read"], "deny");
        assert_eq!(v["permission"]["edit"], "ask");
        assert_eq!(v["mcp"]["docs"]["type"], "local");
        assert!(v["mcp"].get("hespa").is_none());
        // Unparsable user content is replaced rather than breaking OpenCode's start.
        let v: Value = serde_json::from_str(&opencode_inline_config(Some("{not json"), None))
            .unwrap_or_default();
        assert_eq!(v["permission"]["bash"], "ask");
    }
}
