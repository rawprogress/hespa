//! Configuration types for bots running an Agent Client Protocol (ACP) agent as their
//! engine (`EngineKind::Acp`).
//!
//! Hespa speaks ACP as a *client* over stdio JSON-RPC to any ACP agent (OpenCode, Gemini
//! CLI, Antigravity CLI, Goose, ...). A bot either names a built-in preset or a custom
//! command line.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// How a bot launches its ACP agent.
///
/// Either `preset` names a built-in preset (resolved on `PATH` when the session starts)
/// or `command` names the agent binary. When both are set, `command`/`args` win and the
/// preset only contributes its environment allowlist.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct AcpAgentConfig {
    /// Built-in preset name (`gemini`, `agy`, `opencode`, `goose`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Agent binary (name on `PATH` or absolute path). Empty when `preset` is used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
    pub command: String,
    /// Arguments that start the agent in ACP stdio mode (e.g. `["acp"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub args: Vec<String>,
    /// Extra environment variables set on the agent process. Do not store secrets here:
    /// list secret variable names in `[engine] env_passthrough` or use the bot's auth mode.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<BTreeMap<String, String>>", optional))]
    pub env: BTreeMap<String, String>,
}

impl AcpAgentConfig {
    /// A config that uses the built-in preset `name`.
    pub fn from_preset(name: impl Into<String>) -> Self {
        Self {
            preset: Some(name.into()),
            ..Self::default()
        }
    }

    /// A config that runs `command args...`.
    pub fn from_command(command: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            command: command.into(),
            args,
            ..Self::default()
        }
    }

    /// The preset name, trimmed, when set and non-empty.
    pub fn preset_name(&self) -> Option<&str> {
        self.preset
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Whether the config names something to launch (a preset or a command).
    pub fn is_launchable(&self) -> bool {
        self.preset_name().is_some() || !self.command.trim().is_empty()
    }

    /// Short human-readable label: `preset gemini` or the command line.
    pub fn label(&self) -> String {
        if self.command.trim().is_empty() {
            return match self.preset_name() {
                Some(preset) => format!("preset {preset}"),
                None => "not configured".to_owned(),
            };
        }
        self.command_line()
    }

    /// The configured command line (`command arg1 arg2`), quoting arguments with spaces.
    pub fn command_line(&self) -> String {
        let mut parts = vec![self.command.trim().to_owned()];
        parts.extend(self.args.iter().map(|a| {
            if a.is_empty() || a.chars().any(char::is_whitespace) {
                format!("\"{a}\"")
            } else {
                a.clone()
            }
        }));
        parts.join(" ")
    }
}

/// A built-in ACP agent preset and whether its binary was found on `PATH`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct AcpPresetInfo {
    /// Preset name used in `AcpAgentConfig::preset` (`gemini`, `agy`, ...).
    pub name: String,
    /// Display name (`Gemini CLI`).
    pub display_name: String,
    /// Binary looked up on `PATH`.
    pub command: String,
    /// Arguments that start ACP mode (as detected for the installed version).
    #[serde(default)]
    pub args: Vec<String>,
    /// Whether the binary was found and supports ACP.
    pub available: bool,
    /// Version reported by the binary, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Splits a shell-like command line into words, honoring single and double quotes and
/// backslash escapes outside single quotes. Used by the TUI, Web and CLI editors to turn
/// one "command line" input into `command` + `args`.
pub fn split_command_line(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.push(c);
                }
            }
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else {
                    current.push(c);
                }
            }
            None => {
                if c.is_whitespace() {
                    if in_word {
                        words.push(std::mem::take(&mut current));
                        in_word = false;
                    }
                } else if c == '\'' || c == '"' {
                    quote = Some(c);
                    in_word = true;
                } else if c == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                    in_word = true;
                } else {
                    current.push(c);
                    in_word = true;
                }
            }
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// Parses a command line into an [`AcpAgentConfig`] (`None` when it is blank).
pub fn acp_config_from_command_line(input: &str) -> Option<AcpAgentConfig> {
    let mut words = split_command_line(input).into_iter();
    let command = words.next()?;
    Some(AcpAgentConfig::from_command(command, words.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_command_lines_with_quotes_and_escapes() {
        assert_eq!(
            split_command_line("opencode acp"),
            vec!["opencode".to_owned(), "acp".to_owned()]
        );
        assert_eq!(
            split_command_line(r#"  my-agent --flag "two words" 'it''s' a\ b "" "#),
            vec![
                "my-agent".to_owned(),
                "--flag".to_owned(),
                "two words".to_owned(),
                "its".to_owned(),
                "a b".to_owned(),
                String::new(),
            ]
        );
        assert!(split_command_line("   ").is_empty());
    }

    #[test]
    fn config_labels_and_launchability() {
        let preset = AcpAgentConfig::from_preset("gemini");
        assert!(preset.is_launchable());
        assert_eq!(preset.label(), "preset gemini");

        let custom = acp_config_from_command_line("my agent --acp \"x y\"").unwrap_or_default();
        assert_eq!(custom.command, "my");
        assert_eq!(custom.label(), "my agent --acp \"x y\"");

        assert!(!AcpAgentConfig::default().is_launchable());
        assert!(acp_config_from_command_line("  ").is_none());
    }

    #[test]
    fn config_serializes_compactly() {
        let cfg = AcpAgentConfig::from_preset("agy");
        assert_eq!(
            serde_json::to_value(&cfg).unwrap_or_default(),
            serde_json::json!({"preset": "agy"})
        );
        let parsed: AcpAgentConfig =
            serde_json::from_value(serde_json::json!({"command": "opencode", "args": ["acp"]}))
                .unwrap_or_default();
        assert_eq!(parsed.command, "opencode");
        assert_eq!(parsed.args, vec!["acp".to_owned()]);
    }
}
