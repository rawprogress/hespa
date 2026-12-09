//! Allowlist-based environment for every subprocess Hespa spawns on behalf of a bot.
//!
//! The daemon's own environment can hold secrets the engines must never see
//! (`HESPA_AUTH_TOKEN`, `HESPA_GITHUB_WEBHOOK_SECRET`, Telegram/Discord/Slack bot tokens,
//! `ntfy` tokens, cloud credentials meant for other tools). Engine CLIs, their native
//! shell tools, container runtimes and shell quality gates therefore start from an
//! empty environment and only receive:
//!
//! 1. the [`BASE_EXACT`] / [`BASE_PREFIXES`] system and toolchain variables,
//! 2. the engine's own configuration/auth variables ([`engine_prefixes`]) for engine CLIs,
//!    or container-runtime variables for `docker` / `podman`,
//! 3. names the operator lists in `config.toml` under `[engine] env_passthrough`,
//! 4. variables Hespa sets explicitly on the command afterwards (auth vars resolved from a
//!    bot's `api_key_env`, base URLs, `DISABLE_AUTOUPDATER`, `NO_PROXY`, MCP tokens).
//!
//! Names starting with `HESPA_` are never inherited, not even through the passthrough list.

use std::ffi::OsString;
use std::sync::{OnceLock, PoisonError, RwLock};

use hespa_proto::EngineKind;
use tokio::process::Command;

/// Exact variable names every Hespa subprocess inherits from the daemon.
pub const BASE_EXACT: &[&str] = &[
    // Identity, locale, terminal.
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    "TERM",
    "COLORTERM",
    "TERM_PROGRAM",
    "NO_COLOR",
    "FORCE_COLOR",
    "TZ",
    "TMPDIR",
    "TMP",
    "TEMP",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "__CF_USER_TEXT_ENCODING",
    // Network proxies and TLS trust stores.
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    // SSH agent and git identity (no credentials).
    "SSH_AUTH_SOCK",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    // Language toolchains, so engine shell tools and quality gates find compilers.
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "GOPATH",
    "GOROOT",
    "GOBIN",
    "JAVA_HOME",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
    "NVM_DIR",
    "NVM_BIN",
    "VOLTA_HOME",
    "PNPM_HOME",
    "BUN_INSTALL",
    "DENO_DIR",
    "PYENV_ROOT",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "CONDA_DEFAULT_ENV",
    "RBENV_ROOT",
    "GEM_HOME",
    "GEM_PATH",
    "HOMEBREW_PREFIX",
    "HOMEBREW_CELLAR",
    "HOMEBREW_REPOSITORY",
    "MANPATH",
    "INFOPATH",
    "PKG_CONFIG_PATH",
];

/// Variable name prefixes every Hespa subprocess inherits from the daemon.
pub const BASE_PREFIXES: &[&str] = &["LC_", "XDG_"];

/// Prefix that is never inherited from the daemon environment.
pub const DENIED_PREFIX: &str = "HESPA_";

/// Extra variables forwarded to the `docker` / `podman` CLI process (not into the container).
const CONTAINER_RUNTIME_EXACT: &[&str] = &["REGISTRY_AUTH_FILE"];
const CONTAINER_RUNTIME_PREFIXES: &[&str] = &["DOCKER_", "CONTAINER_", "CONTAINERS_", "PODMAN_"];

/// Which kind of subprocess an environment is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvProfile {
    /// An official engine CLI running on the host.
    Engine(EngineKind),
    /// The `docker` / `podman` CLI that launches a sandbox container.
    ContainerRuntime,
    /// A host shell command (quality gate, pre-check, worktree setup).
    Shell,
}

/// Configuration / auth variable prefixes an engine CLI reads itself.
pub const fn engine_prefixes(engine: EngineKind) -> &'static [&'static str] {
    match engine {
        // Claude Code also supports Amazon Bedrock and Google Vertex AI providers.
        EngineKind::ClaudeCode => &[
            "ANTHROPIC_",
            "CLAUDE_",
            "AWS_",
            "CLOUD_ML_REGION",
            "VERTEX_REGION_",
            "DISABLE_",
        ],
        EngineKind::Codex => &["OPENAI_", "CODEX_", "AZURE_OPENAI_"],
        EngineKind::Gemini | EngineKind::Antigravity => &["GEMINI_", "GOOGLE_"],
        // Generic ACP agents get only the base allowlist; presets add their own
        // prefixes via [`inherit_prefixes`].
        EngineKind::Acp => &[],
    }
}

fn passthrough_slot() -> &'static RwLock<Vec<String>> {
    static SLOT: OnceLock<RwLock<Vec<String>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(Vec::new()))
}

/// Sets the process-wide `[engine] env_passthrough` list (called once at daemon start).
pub fn set_env_passthrough(names: Vec<String>) {
    let cleaned: Vec<String> = names
        .into_iter()
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .collect();
    let mut guard = passthrough_slot()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    *guard = cleaned;
}

/// Returns the configured `[engine] env_passthrough` list.
pub fn env_passthrough() -> Vec<String> {
    passthrough_slot()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn matches_any(name: &str, exact: &[&str], prefixes: &[&str]) -> bool {
    exact.contains(&name) || prefixes.iter().any(|p| name.starts_with(p))
}

/// Whether a daemon environment variable `name` may be inherited by a `profile` subprocess.
pub fn is_inheritable(name: &str, profile: EnvProfile, passthrough: &[String]) -> bool {
    if name.is_empty() || name.starts_with(DENIED_PREFIX) {
        return false;
    }
    if matches_any(name, BASE_EXACT, BASE_PREFIXES) {
        return true;
    }
    if passthrough.iter().any(|p| p == name) {
        return true;
    }
    match profile {
        EnvProfile::Engine(engine) => engine_prefixes(engine).iter().any(|p| name.starts_with(p)),
        EnvProfile::ContainerRuntime => {
            matches_any(name, CONTAINER_RUNTIME_EXACT, CONTAINER_RUNTIME_PREFIXES)
        }
        EnvProfile::Shell => false,
    }
}

/// Filters `vars` down to the variables a `profile` subprocess may inherit.
pub fn filter_env<I>(
    vars: I,
    profile: EnvProfile,
    passthrough: &[String],
) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    vars.into_iter()
        .filter(|(key, _)| {
            key.to_str()
                .is_some_and(|k| is_inheritable(k, profile, passthrough))
        })
        .collect()
}

/// The daemon's current environment filtered for a `profile` subprocess.
pub fn inherited_env(profile: EnvProfile) -> Vec<(OsString, OsString)> {
    filter_env(std::env::vars_os(), profile, &env_passthrough())
}

/// Replaces `cmd`'s inherited environment with the allowlisted daemon environment.
///
/// Call this before any explicit `cmd.env(..)`: it clears everything set so far.
pub fn apply_filtered_env(cmd: &mut Command, profile: EnvProfile) {
    cmd.env_clear();
    for (key, value) in inherited_env(profile) {
        cmd.env(&key, &value);
    }
}

/// Additionally inherits daemon variables starting with one of `prefixes` (never
/// `HESPA_*`). Used for ACP agent presets that read their own provider variables.
pub fn inherit_prefixes(cmd: &mut Command, prefixes: &[&str]) {
    for (key, value) in inherited_with_prefixes(std::env::vars_os(), prefixes) {
        cmd.env(&key, &value);
    }
}

/// `vars` filtered to the names starting with one of `prefixes` (never `HESPA_*`).
pub fn inherited_with_prefixes<I>(vars: I, prefixes: &[&str]) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    vars.into_iter()
        .filter(|(key, _)| {
            key.to_str().is_some_and(|k| {
                !k.starts_with(DENIED_PREFIX) && prefixes.iter().any(|p| k.starts_with(p))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn names(filtered: &[(OsString, OsString)]) -> Vec<String> {
        filtered
            .iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect()
    }

    fn sample_host_env() -> Vec<(OsString, OsString)> {
        vars(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/dev"),
            ("LC_ALL", "C.UTF-8"),
            ("XDG_CONFIG_HOME", "/home/dev/.config"),
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
            ("CARGO_HOME", "/home/dev/.cargo"),
            ("HESPA_AUTH_TOKEN", "daemon-secret"),
            ("HESPA_GITHUB_WEBHOOK_SECRET", "gh-secret"),
            ("TELEGRAM_BOT_TOKEN", "tg-secret"),
            ("DISCORD_BOT_TOKEN", "dc-secret"),
            ("SLACK_APP_TOKEN", "xapp-secret"),
            ("NTFY_TOKEN", "ntfy-secret"),
            ("GH_TOKEN", "ghp-secret"),
            ("ANTHROPIC_API_KEY", "sk-ant"),
            ("CLAUDE_CONFIG_DIR", "/home/dev/.claude"),
            ("OPENAI_API_KEY", "sk-oai"),
            ("CODEX_HOME", "/home/dev/.codex"),
            ("GEMINI_API_KEY", "gm-key"),
            ("GOOGLE_CLOUD_PROJECT", "proj"),
            ("DOCKER_HOST", "unix:///run/docker.sock"),
            ("MY_TOOL_SETTING", "x"),
        ])
    }

    #[test]
    fn acp_agents_get_base_env_plus_their_preset_prefixes_only() {
        let filtered = filter_env(sample_host_env(), EnvProfile::Engine(EngineKind::Acp), &[]);
        let kept = names(&filtered);
        assert!(kept.contains(&"PATH".to_owned()));
        for secret in [
            "HESPA_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "GH_TOKEN",
        ] {
            assert!(!kept.contains(&secret.to_owned()), "{secret} leaked");
        }
        let extra = inherited_with_prefixes(
            sample_host_env()
                .into_iter()
                .chain(vars(&[("HESPA_GEMINI", "x")])),
            &["GEMINI_", "GOOGLE_", "HESPA_"],
        );
        assert_eq!(
            names(&extra),
            vec![
                "GEMINI_API_KEY".to_owned(),
                "GOOGLE_CLOUD_PROJECT".to_owned()
            ]
        );
    }

    #[test]
    fn engine_env_strips_hespa_and_channel_secrets_but_keeps_engine_auth() {
        let filtered = filter_env(
            sample_host_env(),
            EnvProfile::Engine(EngineKind::ClaudeCode),
            &[],
        );
        let kept = names(&filtered);
        for secret in [
            "HESPA_AUTH_TOKEN",
            "HESPA_GITHUB_WEBHOOK_SECRET",
            "TELEGRAM_BOT_TOKEN",
            "DISCORD_BOT_TOKEN",
            "SLACK_APP_TOKEN",
            "NTFY_TOKEN",
            "GH_TOKEN",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "DOCKER_HOST",
            "MY_TOOL_SETTING",
        ] {
            assert!(
                !kept.iter().any(|k| k == secret),
                "{secret} must be stripped"
            );
        }
        for keep in [
            "PATH",
            "HOME",
            "LC_ALL",
            "XDG_CONFIG_HOME",
            "HTTPS_PROXY",
            "SSH_AUTH_SOCK",
            "CARGO_HOME",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CONFIG_DIR",
        ] {
            assert!(kept.iter().any(|k| k == keep), "{keep} must be kept");
        }
    }

    #[test]
    fn each_engine_only_sees_its_own_auth_prefixes() {
        let codex = names(&filter_env(
            sample_host_env(),
            EnvProfile::Engine(EngineKind::Codex),
            &[],
        ));
        assert!(codex.iter().any(|k| k == "OPENAI_API_KEY"));
        assert!(codex.iter().any(|k| k == "CODEX_HOME"));
        assert!(!codex.iter().any(|k| k == "ANTHROPIC_API_KEY"));

        for engine in [EngineKind::Gemini, EngineKind::Antigravity] {
            let gemini = names(&filter_env(
                sample_host_env(),
                EnvProfile::Engine(engine),
                &[],
            ));
            assert!(gemini.iter().any(|k| k == "GEMINI_API_KEY"));
            assert!(gemini.iter().any(|k| k == "GOOGLE_CLOUD_PROJECT"));
            assert!(!gemini.iter().any(|k| k == "OPENAI_API_KEY"));
            assert!(!gemini.iter().any(|k| k == "HESPA_AUTH_TOKEN"));
        }
    }

    #[test]
    fn passthrough_adds_names_but_never_reenables_hespa_vars() {
        let passthrough = vec![
            "MY_TOOL_SETTING".to_owned(),
            "GH_TOKEN".to_owned(),
            "HESPA_AUTH_TOKEN".to_owned(),
        ];
        let kept = names(&filter_env(
            sample_host_env(),
            EnvProfile::Shell,
            &passthrough,
        ));
        assert!(kept.iter().any(|k| k == "MY_TOOL_SETTING"));
        assert!(kept.iter().any(|k| k == "GH_TOKEN"));
        assert!(!kept.iter().any(|k| k == "HESPA_AUTH_TOKEN"));
    }

    #[test]
    fn shell_and_runtime_profiles_exclude_engine_credentials() {
        let shell = names(&filter_env(sample_host_env(), EnvProfile::Shell, &[]));
        assert!(shell.iter().any(|k| k == "PATH"));
        assert!(shell.iter().any(|k| k == "CARGO_HOME"));
        assert!(!shell.iter().any(|k| k == "ANTHROPIC_API_KEY"));
        assert!(!shell.iter().any(|k| k == "DOCKER_HOST"));

        let runtime = names(&filter_env(
            sample_host_env(),
            EnvProfile::ContainerRuntime,
            &[],
        ));
        assert!(runtime.iter().any(|k| k == "DOCKER_HOST"));
        assert!(!runtime.iter().any(|k| k == "ANTHROPIC_API_KEY"));
        assert!(!runtime.iter().any(|k| k == "HESPA_AUTH_TOKEN"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn apply_filtered_env_clears_inherited_secrets_from_child() {
        // `PATH` is allowlisted and always present; explicit values set afterwards survive.
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("printf '%s|%s' \"${PATH:+set}\" \"$EXPLICIT\"");
        apply_filtered_env(&mut cmd, EnvProfile::Shell);
        cmd.env("EXPLICIT", "yes");
        let out = cmd.output().await.unwrap_or_else(|e| panic!("spawn: {e}"));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "set|yes");
    }
}
