//! Explicit mapping of Hespa settings onto Codex configuration: permission modes to
//! Codex approval policy + sandbox mode, and Hespa's loopback MCP server plus the bot's
//! library MCP servers to Codex `mcp_servers` entries.
//!
//! Nothing here writes into the user's `~/.codex/config.toml`: the app-server transport
//! sends the values in `thread/start` / `thread/resume` / `thread/fork` params (over
//! stdin), the `exec` transport passes `-c key=value` overrides. Secret values (MCP
//! bearer tokens, `env` values, HTTP header values) never appear on the command line.

use hespa_proto::{PermissionMode, ReasoningEffort};
use serde_json::{Map, Value, json};

use crate::LaunchConfig;
use crate::util::read_hespa_mcp_config;

/// Environment variable carrying Hespa's loopback MCP Bearer token into Codex CLI.
pub const HESPA_MCP_TOKEN_ENV: &str = "HESPA_MCP_TOKEN";

/// Variables of the Codex process itself that library MCP `env` entries never override.
const PROTECTED_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "SHELL",
    "TMPDIR",
    HESPA_MCP_TOKEN_ENV,
];

/// Name of Hespa's loopback MCP server inside Codex.
pub const HESPA_MCP_SERVER: &str = "hespa";

/// How a Hespa permission mode runs under Codex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodexPolicy {
    /// Codex `approval_policy` (`untrusted`, `on-request`, `never`).
    pub approval_policy: &'static str,
    /// Codex `sandbox_mode` (`read-only`, `workspace-write`, `danger-full-access`).
    pub sandbox_mode: &'static str,
    /// Codex `approvals_reviewer` (`user` or `auto_review`).
    pub approvals_reviewer: &'static str,
}

impl CodexPolicy {
    /// The `SandboxPolicy` object `turn/start` takes for this sandbox mode.
    pub fn sandbox_policy(&self) -> Value {
        match self.sandbox_mode {
            "read-only" => json!({ "type": "readOnly" }),
            "danger-full-access" => json!({ "type": "dangerFullAccess" }),
            _ => json!({ "type": "workspaceWrite" }),
        }
    }
}

/// Maps a Hespa permission mode to the Codex policy used by the interactive app-server
/// transport, where approval requests become Hespa permission prompts:
///
/// | Hespa mode          | approval_policy | sandbox_mode       | approvals_reviewer |
/// |---------------------|-----------------|--------------------|--------------------|
/// | `manual`            | `untrusted`     | `workspace-write`  | `user`             |
/// | `acceptEdits`       | `on-request`    | `workspace-write`  | `user`             |
/// | `auto`              | `on-request`    | `workspace-write`  | `auto_review`      |
/// | `plan`              | `on-request`    | `read-only`        | `user`             |
/// | `dontAsk`           | `never`         | `workspace-write`  | `user`             |
/// | `bypassPermissions` | `never`         | `danger-full-access` | `user`           |
///
/// `manual` asks before every file change and every command outside Codex's trusted
/// read-only set. `acceptEdits` lets Codex edit and run commands inside the workspace
/// sandbox and asks only to leave it. `auto` routes those escalations to Codex's own
/// automatic reviewer. `plan` keeps the workspace read-only. `dontAsk` never asks: what
/// the sandbox blocks is refused.
pub fn codex_policy(mode: PermissionMode) -> CodexPolicy {
    let (approval_policy, sandbox_mode, approvals_reviewer) = match mode {
        PermissionMode::Manual => ("untrusted", "workspace-write", "user"),
        PermissionMode::AcceptEdits => ("on-request", "workspace-write", "user"),
        PermissionMode::Auto => ("on-request", "workspace-write", "auto_review"),
        PermissionMode::Plan => ("on-request", "read-only", "user"),
        PermissionMode::DontAsk => ("never", "workspace-write", "user"),
        PermissionMode::BypassPermissions => ("never", "danger-full-access", "user"),
    };
    CodexPolicy {
        approval_policy,
        sandbox_mode,
        approvals_reviewer,
    }
}

/// The Codex policy for the non-interactive `codex exec` fallback, which cannot show
/// approval prompts: every mode except `auto` runs with `approval_policy = "never"` and
/// relies on the sandbox (`manual`, `acceptEdits` and `dontAsk` may edit inside the
/// workspace, `plan` is read-only); `auto` keeps Codex's automatic reviewer.
/// `bypassPermissions` uses `--dangerously-bypass-approvals-and-sandbox`.
pub fn codex_exec_policy(mode: PermissionMode) -> CodexPolicy {
    match mode {
        PermissionMode::Auto | PermissionMode::BypassPermissions => codex_policy(mode),
        PermissionMode::Plan => CodexPolicy {
            approval_policy: "never",
            sandbox_mode: "read-only",
            approvals_reviewer: "user",
        },
        PermissionMode::Manual | PermissionMode::AcceptEdits | PermissionMode::DontAsk => {
            CodexPolicy {
                approval_policy: "never",
                sandbox_mode: "workspace-write",
                approvals_reviewer: "user",
            }
        }
    }
}

/// Maps Hespa's [`ReasoningEffort`] to Codex CLI's accepted `model_reasoning_effort` values,
/// clamping `Max` -> `"high"` so Codex CLI never rejects `"max"`.
pub fn codex_reasoning_effort(effort: ReasoningEffort) -> Option<&'static str> {
    match effort {
        ReasoningEffort::Default => None,
        ReasoningEffort::Low => Some("low"),
        ReasoningEffort::Medium => Some("medium"),
        ReasoningEffort::High => Some("high"),
        ReasoningEffort::XHigh => Some("xhigh"),
        ReasoningEffort::Max => Some("high"),
    }
}

/// Renders `raw` as a TOML basic string literal.
pub fn toml_string_literal(raw: &str) -> String {
    serde_json::to_string(raw).unwrap_or_else(|_| format!("\"{}\"", raw.replace('"', "")))
}

fn toml_string_array(items: &[String]) -> String {
    let parts: Vec<String> = items.iter().map(|s| toml_string_literal(s)).collect();
    format!("[{}]", parts.join(", "))
}

/// One MCP server handed to Codex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexMcpServer {
    pub name: String,
    pub transport: CodexMcpTransport,
}

/// Transport of a [`CodexMcpServer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexMcpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: Option<String>,
        env: Vec<(String, String)>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
        /// Environment variable holding a Bearer token (Codex `bearer_token_env_var`).
        bearer_token_env_var: Option<String>,
    },
}

/// MCP servers for one Codex process plus the environment it needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexMcpPlan {
    pub servers: Vec<CodexMcpServer>,
    /// Variables to set on the Codex process (e.g. [`HESPA_MCP_TOKEN_ENV`]).
    pub env: Vec<(String, String)>,
    /// Library entries that could not be passed to Codex, as user-facing notices.
    pub skipped: Vec<String>,
}

/// Whether `name` is usable as a Codex `mcp_servers` key (`[A-Za-z0-9_-]+`).
fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn string_pairs(val: Option<&Value>) -> Vec<(String, String)> {
    val.and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| {
                    let v = match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                        _ => return None,
                    };
                    (!k.trim().is_empty()).then(|| (k.clone(), v))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Converts one library entry in the Claude Code `.mcp.json` format to a Codex server.
fn library_server(name: &str, entry: &Value) -> Result<CodexMcpServer, String> {
    if !valid_server_name(name) {
        return Err(format!(
            "MCP server `{name}` was not passed to Codex: names may only contain letters, digits, `_` and `-`"
        ));
    }
    if name == HESPA_MCP_SERVER {
        return Err(format!(
            "MCP server `{name}` was not passed to Codex: the name is reserved for Hespa's own MCP server"
        ));
    }
    let kind = entry.get("type").and_then(Value::as_str).unwrap_or("");
    if let Some(command) = entry
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        let args = entry
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| match v {
                        Value::String(s) => Some(s.clone()),
                        Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let cwd = entry
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .filter(|s| !s.trim().is_empty());
        return Ok(CodexMcpServer {
            name: name.to_owned(),
            transport: CodexMcpTransport::Stdio {
                command: command.to_owned(),
                args,
                cwd,
                env: string_pairs(entry.get("env")),
            },
        });
    }
    if kind == "sse" {
        return Err(format!(
            "MCP server `{name}` was not passed to Codex: Codex supports stdio and streamable HTTP servers, not SSE"
        ));
    }
    if let Some(url) = entry
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return Ok(CodexMcpServer {
            name: name.to_owned(),
            transport: CodexMcpTransport::Http {
                url: url.to_owned(),
                headers: string_pairs(entry.get("headers")),
                bearer_token_env_var: None,
            },
        });
    }
    Err(format!(
        "MCP server `{name}` was not passed to Codex: it has neither a `command` nor a `url`"
    ))
}

/// Collects Hespa's loopback MCP server (from `mcp_config_path`) and the bot's library
/// MCP servers (`extra_mcp_servers`) for one Codex process.
pub fn codex_mcp_plan(config: &LaunchConfig) -> CodexMcpPlan {
    let mut plan = CodexMcpPlan::default();
    if let Some(mcp) = read_hespa_mcp_config(config.mcp_config_path.as_deref()) {
        let bearer_token_env_var = mcp.bearer_token.map(|token| {
            plan.env.push((HESPA_MCP_TOKEN_ENV.to_owned(), token));
            HESPA_MCP_TOKEN_ENV.to_owned()
        });
        plan.servers.push(CodexMcpServer {
            name: HESPA_MCP_SERVER.to_owned(),
            transport: CodexMcpTransport::Http {
                url: mcp.url,
                headers: Vec::new(),
                bearer_token_env_var,
            },
        });
    }
    for (name, entry) in &config.extra_mcp_servers {
        match library_server(name.trim(), entry) {
            Ok(server) => plan.servers.push(server),
            Err(notice) => plan.skipped.push(notice),
        }
    }
    plan
}

impl CodexMcpPlan {
    /// The `mcp_servers` table for app-server `thread/*` params (`config.mcp_servers`).
    /// Sent over stdin, so `env` and header values are included as they are.
    pub fn app_server_config(&self) -> Option<Value> {
        if self.servers.is_empty() {
            return None;
        }
        let mut servers = Map::new();
        for server in &self.servers {
            let entry = match &server.transport {
                CodexMcpTransport::Stdio {
                    command,
                    args,
                    cwd,
                    env,
                } => {
                    let mut entry = json!({ "command": command, "args": args });
                    if let Some(obj) = entry.as_object_mut() {
                        if let Some(cwd) = cwd {
                            obj.insert("cwd".to_owned(), json!(cwd));
                        }
                        if !env.is_empty() {
                            let env: Map<String, Value> = env
                                .iter()
                                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                                .collect();
                            obj.insert("env".to_owned(), Value::Object(env));
                        }
                    }
                    entry
                }
                CodexMcpTransport::Http {
                    url,
                    headers,
                    bearer_token_env_var,
                } => {
                    let mut entry = json!({ "url": url });
                    if let Some(obj) = entry.as_object_mut() {
                        if !headers.is_empty() {
                            let headers: Map<String, Value> = headers
                                .iter()
                                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                                .collect();
                            obj.insert("http_headers".to_owned(), Value::Object(headers));
                        }
                        if let Some(var) = bearer_token_env_var {
                            obj.insert("bearer_token_env_var".to_owned(), json!(var));
                        }
                    }
                    entry
                }
            };
            servers.insert(server.name.clone(), entry);
        }
        Some(Value::Object(servers))
    }

    /// `-c mcp_servers.*` overrides for `codex exec`, plus the variables those overrides
    /// reference. `env` values are passed by name (`env_vars`) and header values through
    /// generated variables (`env_http_headers`), so no secret appears in argv.
    pub fn exec_overrides(&self) -> (Vec<String>, Vec<(String, String)>) {
        let mut args = Vec::new();
        let mut env = self.env.clone();
        let mut push = |key: String, value: String| {
            args.push("-c".to_owned());
            args.push(format!("{key}={value}"));
        };
        for server in &self.servers {
            let prefix = format!("mcp_servers.{}", server.name);
            match &server.transport {
                CodexMcpTransport::Stdio {
                    command,
                    args: cmd_args,
                    cwd,
                    env: server_env,
                } => {
                    push(format!("{prefix}.command"), toml_string_literal(command));
                    if !cmd_args.is_empty() {
                        push(format!("{prefix}.args"), toml_string_array(cmd_args));
                    }
                    if let Some(cwd) = cwd {
                        push(format!("{prefix}.cwd"), toml_string_literal(cwd));
                    }
                    if !server_env.is_empty() {
                        let names: Vec<String> =
                            server_env.iter().map(|(k, _)| k.clone()).collect();
                        push(format!("{prefix}.env_vars"), toml_string_array(&names));
                        // Never override the variables Codex itself runs on; the server
                        // then sees Codex's own value for them.
                        env.extend(
                            server_env
                                .iter()
                                .filter(|(k, _)| !PROTECTED_ENV.contains(&k.as_str()))
                                .cloned(),
                        );
                    }
                }
                CodexMcpTransport::Http {
                    url,
                    headers,
                    bearer_token_env_var,
                } => {
                    push(format!("{prefix}.url"), toml_string_literal(url));
                    if let Some(var) = bearer_token_env_var {
                        push(
                            format!("{prefix}.bearer_token_env_var"),
                            toml_string_literal(var),
                        );
                    }
                    if !headers.is_empty() {
                        let mut table = Vec::new();
                        for (i, (header, value)) in headers.iter().enumerate() {
                            let var = format!(
                                "HESPA_MCP_{}_HEADER_{i}",
                                server.name.to_ascii_uppercase().replace('-', "_")
                            );
                            table.push(format!(
                                "{} = {}",
                                toml_string_literal(header),
                                toml_string_literal(&var)
                            ));
                            env.push((var, value.clone()));
                        }
                        push(
                            format!("{prefix}.env_http_headers"),
                            format!("{{ {} }}", table.join(", ")),
                        );
                    }
                }
            }
        }
        (args, env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hespa_proto::{AuthMode, EngineKind, SandboxMode};
    use std::path::PathBuf;
    use uuid::Uuid;

    fn config(mcp_config_path: Option<PathBuf>, library: Vec<(String, Value)>) -> LaunchConfig {
        LaunchConfig {
            engine: EngineKind::Codex,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path: PathBuf::from("/tmp/codex-policy-ws"),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
            mcp_config_path,
            append_system_prompt: None,
            sandbox: SandboxMode::Off,
            sandbox_image: None,
            sandbox_network_none: false,
            session_name: None,
            state_dir: None,
            acp: None,
            extra_env: Vec::new(),
            extra_mcp_servers: library.into_iter().collect(),
            antigravity_profile_dir: None,
        }
    }

    #[test]
    fn every_permission_mode_maps_to_an_explicit_codex_policy() {
        let table = [
            (
                PermissionMode::Manual,
                "untrusted",
                "workspace-write",
                "user",
            ),
            (
                PermissionMode::AcceptEdits,
                "on-request",
                "workspace-write",
                "user",
            ),
            (
                PermissionMode::Auto,
                "on-request",
                "workspace-write",
                "auto_review",
            ),
            (PermissionMode::Plan, "on-request", "read-only", "user"),
            (PermissionMode::DontAsk, "never", "workspace-write", "user"),
            (
                PermissionMode::BypassPermissions,
                "never",
                "danger-full-access",
                "user",
            ),
        ];
        for (mode, approval, sandbox, reviewer) in table {
            let p = codex_policy(mode);
            assert_eq!(
                (p.approval_policy, p.sandbox_mode, p.approvals_reviewer),
                (approval, sandbox, reviewer),
                "{mode:?}"
            );
        }
        assert_eq!(
            codex_policy(PermissionMode::Plan).sandbox_policy(),
            json!({ "type": "readOnly" })
        );
        assert_eq!(
            codex_policy(PermissionMode::Manual).sandbox_policy(),
            json!({ "type": "workspaceWrite" })
        );
        assert_eq!(
            codex_policy(PermissionMode::BypassPermissions).sandbox_policy(),
            json!({ "type": "dangerFullAccess" })
        );
    }

    #[test]
    fn exec_policy_never_waits_for_an_approval_nobody_can_answer() {
        for mode in [
            PermissionMode::Manual,
            PermissionMode::AcceptEdits,
            PermissionMode::DontAsk,
        ] {
            let p = codex_exec_policy(mode);
            assert_eq!(
                (p.approval_policy, p.sandbox_mode),
                ("never", "workspace-write")
            );
        }
        let plan = codex_exec_policy(PermissionMode::Plan);
        assert_eq!(
            (plan.approval_policy, plan.sandbox_mode),
            ("never", "read-only")
        );
        let auto = codex_exec_policy(PermissionMode::Auto);
        assert_eq!(auto.approvals_reviewer, "auto_review");
    }

    #[test]
    fn mcp_plan_wires_hespa_and_library_servers_without_secrets_in_argv() {
        let tmp = tempfile::tempdir().unwrap();
        let mcp_path = tmp.path().join("mcp.json");
        std::fs::write(
            &mcp_path,
            r#"{"mcpServers":{"hespa":{"type":"http","url":"http://127.0.0.1:7420/mcp","headers":{"Authorization":"Bearer tok_secret"}}}}"#,
        )
        .unwrap();
        let library = vec![
            (
                "github".to_owned(),
                json!({"command":"npx","args":["-y","github-mcp"],"env":{"GITHUB_TOKEN":"gh_secret"}}),
            ),
            (
                "linear".to_owned(),
                json!({"type":"http","url":"https://mcp.linear.app/mcp","headers":{"Authorization":"Bearer lin_secret"}}),
            ),
            (
                "old-sse".to_owned(),
                json!({"type":"sse","url":"https://x/sse"}),
            ),
            ("bad name".to_owned(), json!({"command":"x"})),
            ("hespa".to_owned(), json!({"command":"x"})),
            ("empty".to_owned(), json!({})),
        ];
        let plan = codex_mcp_plan(&config(Some(mcp_path), library));
        let names: Vec<&str> = plan.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["hespa", "github", "linear"]);
        assert_eq!(plan.skipped.len(), 4, "{:?}", plan.skipped);
        assert!(plan.skipped.iter().any(|s| s.contains("SSE")));

        // app-server: one `mcp_servers` table sent over stdin.
        let cfg = plan.app_server_config().unwrap();
        assert_eq!(cfg["hespa"]["url"], "http://127.0.0.1:7420/mcp");
        assert_eq!(cfg["hespa"]["bearer_token_env_var"], HESPA_MCP_TOKEN_ENV);
        assert!(!cfg.to_string().contains("tok_secret"));
        assert_eq!(cfg["github"]["command"], "npx");
        assert_eq!(cfg["github"]["args"], json!(["-y", "github-mcp"]));
        assert_eq!(cfg["github"]["env"]["GITHUB_TOKEN"], "gh_secret");
        assert_eq!(
            cfg["linear"]["http_headers"]["Authorization"],
            "Bearer lin_secret"
        );
        assert_eq!(
            plan.env,
            vec![(HESPA_MCP_TOKEN_ENV.to_owned(), "tok_secret".to_owned())]
        );

        // exec: `-c` overrides; secrets only in the child environment.
        let (args, env) = plan.exec_overrides();
        let joined = args.join(" ");
        for secret in ["tok_secret", "gh_secret", "lin_secret"] {
            assert!(
                !joined.contains(secret),
                "{secret} leaked into argv: {joined}"
            );
        }
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "mcp_servers.hespa.url=\"http://127.0.0.1:7420/mcp\""])
        );
        assert!(args.windows(2).any(|w| w
            == [
                "-c",
                "mcp_servers.hespa.bearer_token_env_var=\"HESPA_MCP_TOKEN\""
            ]));
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "mcp_servers.github.command=\"npx\""])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "mcp_servers.github.args=[\"-y\", \"github-mcp\"]"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["-c", "mcp_servers.github.env_vars=[\"GITHUB_TOKEN\"]"])
        );
        assert!(args.windows(2).any(|w| w
            == [
                "-c",
                "mcp_servers.linear.env_http_headers={ \"Authorization\" = \"HESPA_MCP_LINEAR_HEADER_0\" }"
            ]));
        assert!(env.contains(&("GITHUB_TOKEN".to_owned(), "gh_secret".to_owned())));
        assert!(env.contains(&(
            "HESPA_MCP_LINEAR_HEADER_0".to_owned(),
            "Bearer lin_secret".to_owned()
        )));
    }

    #[test]
    fn empty_mcp_plan_adds_nothing() {
        let plan = codex_mcp_plan(&config(None, Vec::new()));
        assert!(plan.servers.is_empty());
        assert!(plan.app_server_config().is_none());
        assert_eq!(plan.exec_overrides(), (Vec::new(), Vec::new()));
    }
}
