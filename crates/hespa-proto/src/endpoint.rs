//! Bots on any OpenAI-compatible HTTP endpoint (Venice, OpenRouter, Ollama, LM Studio,
//! vLLM, llama.cpp, ...).
//!
//! Hespa never calls a model API for agent turns itself. An endpoint bot is an ACP bot
//! running the OpenCode preset with [`AuthMode::CustomEndpoint`]: the daemon writes a
//! per-bot OpenCode config with a custom `@ai-sdk/openai-compatible` provider pointing at
//! the endpoint, and passes the API key only through the agent's environment. The model
//! list comes from the endpoint's own `GET {base_url}/models`.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{AcpAgentConfig, AuthMode, Bot, CreateBotSpec, EngineKind, PermissionMode};

/// ACP preset that backs endpoint bots.
pub const OPENCODE_PRESET: &str = "opencode";

/// Prefix of the `secrets.env` names Hespa generates for API keys entered in the TUI,
/// Web PWA or CLI (`HESPA_BOT_KEY_<bot id>`). Keys under this prefix belong to one bot
/// and are removed with it.
pub const MANAGED_KEY_ENV_PREFIX: &str = "HESPA_BOT_KEY_";

/// A secret sent from a client to the daemon (an API key). It serializes as a plain
/// string on the wire but never shows in `Debug` output, so logging a frame cannot leak it.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(transparent)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret value. Only pass it to the place that stores or uses it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The trimmed secret is empty.
    pub fn is_blank(&self) -> bool {
        self.0.trim().is_empty()
    }

    /// Number of characters (for masked input fields).
    pub fn char_count(&self) -> usize {
        self.0.chars().count()
    }

    /// Appends text (masked input fields).
    pub fn push_str(&mut self, text: &str) {
        self.0.push_str(text);
    }

    /// Removes the last character (masked input fields).
    pub fn pop(&mut self) -> Option<char> {
        self.0.pop()
    }

    /// Empties the secret.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("SecretString(\"\")")
        } else {
            f.write_str("SecretString(***)")
        }
    }
}

/// One model reported by an endpoint's `GET /models`, with the capability hints the
/// endpoint provides (`None` = the endpoint does not say).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct EndpointModelInfo {
    /// Model id sent to the endpoint (`model` in chat completion requests).
    pub id: String,
    /// Display name, when the endpoint provides one that differs from the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Context window in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    /// Maximum output tokens per completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// Supports tool / function calling (required for agent use).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    /// Accepts image input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    /// Produces reasoning output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning: Option<bool>,
    /// The endpoint reports the model as offline / unavailable right now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline: bool,
    /// Model owner / organization, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
}

impl EndpointModelInfo {
    /// A model with only an id.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ..Self::default()
        }
    }

    /// Display name, falling back to the id.
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.id)
    }

    /// The endpoint says the model cannot call tools.
    pub fn lacks_tools(&self) -> bool {
        self.supports_tools == Some(false)
    }

    /// Short capability summary such as `128k ctx · tools · vision`, or
    /// `no tool calling` when the endpoint says the model cannot call tools.
    pub fn capability_hint(&self) -> String {
        let mut parts = Vec::new();
        if let Some(ctx) = self.context_length.filter(|c| *c > 0) {
            parts.push(format!("{} ctx", compact_tokens(ctx)));
        }
        match self.supports_tools {
            Some(true) => parts.push("tools".to_owned()),
            Some(false) => parts.push("no tool calling".to_owned()),
            None => {}
        }
        if self.supports_vision == Some(true) {
            parts.push("vision".to_owned());
        }
        if self.supports_reasoning == Some(true) {
            parts.push("reasoning".to_owned());
        }
        if self.offline {
            parts.push("offline".to_owned());
        }
        parts.join(" · ")
    }

    /// Whether every whitespace-separated term of `query` occurs (case-insensitively) in
    /// the id, the name or the owner. An empty query matches everything.
    pub fn matches(&self, query: &str) -> bool {
        let haystack = format!(
            "{} {} {}",
            self.id,
            self.name.as_deref().unwrap_or_default(),
            self.owned_by.as_deref().unwrap_or_default()
        )
        .to_lowercase();
        query
            .split_whitespace()
            .all(|term| haystack.contains(&term.to_lowercase()))
    }
}

/// `1_000_000` → `1M`, `131_072` → `131k`, `4_096` → `4k`, `512` → `512`.
pub fn compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

/// Indexes of `models` matching `query` (see [`EndpointModelInfo::matches`]).
pub fn filter_endpoint_models(models: &[EndpointModelInfo], query: &str) -> Vec<usize> {
    models
        .iter()
        .enumerate()
        .filter(|(_, m)| m.matches(query))
        .map(|(i, _)| i)
        .collect()
}

/// Sorts models by id (case-insensitive) and drops duplicate ids.
pub fn sort_endpoint_models(models: &mut Vec<EndpointModelInfo>) {
    models.sort_by(|a, b| {
        a.id.to_lowercase()
            .cmp(&b.id.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    models.dedup_by(|a, b| a.id == b.id);
}

/// Normalizes an endpoint base URL: trims it, drops a trailing `/`, and a pasted
/// `/models` or `/chat/completions` suffix. Only `http://` and `https://` URLs are
/// accepted.
pub fn normalize_base_url(raw: &str) -> Result<String, String> {
    let mut url = raw.trim().trim_end_matches('/').to_owned();
    if url.is_empty() {
        return Err("the endpoint base URL is empty".to_owned());
    }
    let lower = url.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    else {
        return Err(format!(
            "the endpoint base URL must start with http:// or https:// (got `{url}`)"
        ));
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err(format!("the endpoint base URL has no host (`{url}`)"));
    }
    if url.chars().any(char::is_whitespace) {
        return Err("the endpoint base URL contains whitespace".to_owned());
    }
    for suffix in ["/chat/completions", "/completions", "/models"] {
        if url.to_ascii_lowercase().ends_with(suffix) {
            url.truncate(url.len() - suffix.len());
            url = url.trim_end_matches('/').to_owned();
        }
    }
    Ok(url)
}

/// Host (and port) of a base URL, for labels: `https://api.venice.ai/api/v1` →
/// `api.venice.ai`.
pub fn endpoint_host(base_url: &str) -> &str {
    let rest = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.rsplit_once('@').map_or(host, |(_, h)| h)
}

/// `secrets.env` name for the API key of `bot_id` entered in a client.
pub fn managed_key_env(bot_id: Uuid) -> String {
    format!(
        "{MANAGED_KEY_ENV_PREFIX}{}",
        bot_id.simple().to_string().to_ascii_uppercase()
    )
}

/// The ACP config of an endpoint bot (the OpenCode preset).
pub fn endpoint_acp_config() -> AcpAgentConfig {
    AcpAgentConfig::from_preset(OPENCODE_PRESET)
}

/// Whether an engine / ACP config / auth mode triple describes an endpoint bot.
pub fn is_endpoint_bot(engine: EngineKind, acp: Option<&AcpAgentConfig>, auth: &AuthMode) -> bool {
    engine == EngineKind::Acp
        && matches!(auth, AuthMode::CustomEndpoint { .. })
        && acp.is_some_and(|cfg| {
            cfg.command.trim().is_empty()
                && cfg
                    .preset_name()
                    .is_some_and(|p| p.eq_ignore_ascii_case(OPENCODE_PRESET))
        })
}

/// The endpoint settings of an endpoint bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotEndpoint<'a> {
    pub base_url: &'a str,
    /// Variable holding the API key (empty: the endpoint needs no key).
    pub api_key_env: &'a str,
}

impl BotEndpoint<'_> {
    /// The key lives in Hespa's `secrets.env` under a name generated for this bot.
    pub fn key_is_managed(&self) -> bool {
        self.api_key_env.starts_with(MANAGED_KEY_ENV_PREFIX)
    }

    /// Masked description of where the key comes from, safe to show in any UI:
    /// `stored (••••••••)`, `$VENICE_API_KEY` or `none`.
    pub fn key_label(&self) -> String {
        let env = self.api_key_env.trim();
        if env.is_empty() {
            "none".to_owned()
        } else if self.key_is_managed() {
            "stored (••••••••)".to_owned()
        } else {
            format!("${env}")
        }
    }
}

impl Bot {
    /// The endpoint settings when this bot is an OpenAI-compatible endpoint bot.
    pub fn openai_endpoint(&self) -> Option<BotEndpoint<'_>> {
        if !is_endpoint_bot(self.engine, self.acp.as_ref(), &self.auth_mode) {
            return None;
        }
        match &self.auth_mode {
            AuthMode::CustomEndpoint {
                base_url,
                api_key_env,
            } => Some(BotEndpoint {
                base_url,
                api_key_env,
            }),
            _ => None,
        }
    }
}

impl CreateBotSpec {
    /// Spec for an endpoint bot. `api_key_env` names the variable holding the key
    /// (empty for keyless local servers, or when the key is sent afterwards with
    /// `set_bot_api_key`).
    pub fn openai_endpoint(
        name: impl Into<String>,
        workspace_path: impl Into<String>,
        base_url: impl Into<String>,
        api_key_env: impl Into<String>,
        model: Option<String>,
        permissions: PermissionMode,
    ) -> Self {
        Self {
            name: name.into(),
            engine: EngineKind::Acp,
            workspace_path: workspace_path.into(),
            persona: String::new(),
            model,
            effort: crate::ReasoningEffort::Default,
            auth_mode: AuthMode::CustomEndpoint {
                base_url: base_url.into(),
                api_key_env: api_key_env.into(),
            },
            permissions,
            acp: Some(endpoint_acp_config()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_string_never_debugs_its_value() {
        let secret = SecretString::new("sk-very-secret");
        assert_eq!(format!("{secret:?}"), "SecretString(***)");
        assert_eq!(
            serde_json::to_string(&secret).unwrap_or_default(),
            "\"sk-very-secret\""
        );
        let back: SecretString = serde_json::from_str("\"abc\"").unwrap_or_default();
        assert_eq!(back.expose(), "abc");
        assert!(SecretString::new("  ").is_blank());
    }

    #[test]
    fn normalizes_base_urls() {
        assert_eq!(
            normalize_base_url(" https://api.venice.ai/api/v1/ ").as_deref(),
            Ok("https://api.venice.ai/api/v1")
        );
        assert_eq!(
            normalize_base_url("http://localhost:11434/v1/models").as_deref(),
            Ok("http://localhost:11434/v1")
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:1234/v1/chat/completions").as_deref(),
            Ok("http://127.0.0.1:1234/v1")
        );
        assert!(normalize_base_url("").is_err());
        assert!(normalize_base_url("ftp://x").is_err());
        assert!(normalize_base_url("https://").is_err());
        assert!(normalize_base_url("https://a b").is_err());
        assert_eq!(
            endpoint_host("https://api.venice.ai/api/v1"),
            "api.venice.ai"
        );
        assert_eq!(
            endpoint_host("http://u:p@localhost:11434/v1"),
            "localhost:11434"
        );
    }

    #[test]
    fn capability_hints_and_search() {
        let mut m = EndpointModelInfo::new("qwen3-coder");
        m.name = Some("Qwen3 Coder".to_owned());
        m.context_length = Some(262_144);
        m.supports_tools = Some(true);
        m.supports_vision = Some(false);
        assert_eq!(m.capability_hint(), "262k ctx · tools");
        assert!(m.matches("QWEN coder"));
        assert!(!m.matches("llama"));
        m.supports_tools = Some(false);
        assert!(m.lacks_tools());
        assert!(m.capability_hint().contains("no tool calling"));
        assert_eq!(compact_tokens(1_000_000), "1M");
        assert_eq!(compact_tokens(1_500_000), "1.5M");
        assert_eq!(compact_tokens(512), "512");
    }

    #[test]
    fn sorts_and_dedups_models() {
        let mut models = vec![
            EndpointModelInfo::new("b"),
            EndpointModelInfo::new("A"),
            EndpointModelInfo::new("b"),
        ];
        sort_endpoint_models(&mut models);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["A", "b"]);
        assert_eq!(filter_endpoint_models(&models, "b"), vec![1]);
    }

    #[test]
    fn recognizes_endpoint_bots() {
        let spec = CreateBotSpec::openai_endpoint(
            "v",
            "/tmp/v",
            "https://api.example.com/v1",
            "",
            Some("m".to_owned()),
            PermissionMode::BypassPermissions,
        );
        assert!(is_endpoint_bot(
            spec.engine,
            spec.acp.as_ref(),
            &spec.auth_mode
        ));
        assert!(!is_endpoint_bot(
            spec.engine,
            Some(&AcpAgentConfig::from_preset("goose")),
            &spec.auth_mode
        ));
        assert!(!is_endpoint_bot(
            spec.engine,
            spec.acp.as_ref(),
            &AuthMode::Subscription
        ));
        let id = Uuid::nil();
        let env = managed_key_env(id);
        assert!(env.starts_with(MANAGED_KEY_ENV_PREFIX));
        let ep = BotEndpoint {
            base_url: "x",
            api_key_env: &env,
        };
        assert!(ep.key_is_managed());
        assert!(ep.key_label().starts_with("stored"));
        let ep = BotEndpoint {
            base_url: "x",
            api_key_env: "VENICE_API_KEY",
        };
        assert_eq!(ep.key_label(), "$VENICE_API_KEY");
    }
}
