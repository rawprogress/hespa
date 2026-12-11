//! CLI subcommand definitions and WebSocket handlers for bots, messaging, search,
//! jobs, inbox, knowledge, cognitive memory, War-Rooms, audit trail, quota,
//! skill/MCP library, and Tailscale remote hosts.

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Subcommand, ValueEnum};
use hespa_proto::{
    AcpAgentConfig, Attachment, AuthMode, ClientFrame, CreateBotSpec, CreateJobSpec,
    CreateLibraryItemSpec, EngineKind, EpistemicState, EventPayload, InboxMode,
    JobAction as ProtoJobAction, JobDelivery, JobKind, JobRun, JobRunOutcome, JobTarget,
    LibraryItemKind, MemoryEmbeddingStatus, MemoryExportFormat, PermissionMode, QuotaPolicy,
    ReasoningEffort, RememberFactSpec, SandboxMode, SecretString, ServerFrame, UpdateBotSpec,
    UpdateJobSpec, acp_config_from_command_line, endpoint_acp_config, normalize_base_url,
};
use serde_json::json;
use uuid::Uuid;

use crate::client::{
    WsStream, connect_and_hello, find_bot_by_name, find_bot_by_name_or_id, recv_frame, send_frame,
};
use crate::resolve::{SESSION_REF_HELP, resolve_bot_session, resolve_session};

mod audit_quota;
mod bot;
mod host;
mod inbox;
mod job;
mod knowledge;
mod library;
mod maintenance;
mod memory;
mod models;
mod room;
mod session;

pub use audit_quota::*;
pub use bot::*;
pub use host::*;
pub use inbox::*;
pub use job::*;
pub use knowledge::*;
pub use library::*;
pub use maintenance::*;
pub use memory::*;
pub use models::*;
pub use room::*;
pub use session::*;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliSandboxMode {
    Off,
    Docker,
    Podman,
}

impl From<CliSandboxMode> for SandboxMode {
    fn from(value: CliSandboxMode) -> Self {
        match value {
            CliSandboxMode::Off => Self::Off,
            CliSandboxMode::Docker => Self::Docker,
            CliSandboxMode::Podman => Self::Podman,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliEngineKind {
    Claude,
    Codex,
    Gemini,
    #[value(alias = "agy")]
    Antigravity,
    /// Any Agent Client Protocol agent (`--acp-preset` or `--acp-command`).
    Acp,
    /// Any OpenAI-compatible endpoint (Venice, OpenRouter, Ollama, LM Studio, vLLM, ...),
    /// run through OpenCode: `--base-url`, `--api-key-stdin` / `--api-key-env`, `--model`.
    #[value(
        name = "openai-compatible",
        alias = "endpoint",
        alias = "openai_compatible"
    )]
    OpenaiCompatible,
}

/// ACP agent options for `hespa bot create` / `hespa bot update` (imply `--engine acp`).
#[derive(Debug, Clone, Default, clap::Args)]
pub struct AcpArgs {
    /// Built-in ACP agent preset: `gemini`, `agy`, `opencode`, or `goose` (found on PATH).
    #[arg(long, conflicts_with = "acp_command")]
    pub acp_preset: Option<String>,

    /// ACP agent command line, e.g. `"opencode acp"` or `"/opt/bin/my-agent --acp"`.
    #[arg(long)]
    pub acp_command: Option<String>,

    /// Extra environment variable for the ACP agent (`KEY=VALUE`, repeatable).
    #[arg(long = "acp-env", value_name = "KEY=VALUE")]
    pub acp_env: Vec<String>,
}

impl AcpArgs {
    fn is_empty(&self) -> bool {
        self.acp_preset.is_none() && self.acp_command.is_none() && self.acp_env.is_empty()
    }

    /// Builds the ACP config (`None` when no ACP option was given).
    pub fn to_config(&self) -> Result<Option<AcpAgentConfig>> {
        if self.is_empty() {
            return Ok(None);
        }
        let mut cfg = match (&self.acp_preset, &self.acp_command) {
            (Some(preset), _) => AcpAgentConfig::from_preset(preset.trim()),
            (None, Some(line)) => acp_config_from_command_line(line)
                .ok_or_else(|| anyhow::anyhow!("`--acp-command` must not be empty"))?,
            (None, None) => bail!("`--acp-env` requires `--acp-preset` or `--acp-command`"),
        };
        for pair in &self.acp_env {
            let Some((key, value)) = pair.split_once('=') else {
                bail!("`--acp-env` expects KEY=VALUE, got `{pair}`");
            };
            let key = key.trim();
            if key.is_empty() {
                bail!("`--acp-env` expects KEY=VALUE, got `{pair}`");
            }
            cfg.env.insert(key.to_owned(), value.to_owned());
        }
        Ok(Some(cfg))
    }
}

/// Resolves the engine for `bot create`: ACP options imply `--engine acp`; `--engine acp`
/// without an agent lists the presets detected on PATH.
async fn engine_with_acp(
    engine: CliEngineKind,
    acp: Option<&AcpAgentConfig>,
) -> Result<EngineKind> {
    match (engine, acp) {
        (CliEngineKind::Claude | CliEngineKind::Acp, Some(_)) => Ok(EngineKind::Acp),
        (CliEngineKind::OpenaiCompatible, _) => Ok(EngineKind::Acp),
        (_, Some(_)) => bail!("`--acp-preset` / `--acp-command` require `--engine acp`"),
        (CliEngineKind::Acp, None) => {
            let presets = hespa_engine::AcpEngineFactory::default()
                .detect_presets()
                .await;
            bail!("{}", acp_presets_hint(&presets))
        }
        (other, None) => Ok(other.into()),
    }
}

/// "pick a preset" help listing detected ACP presets.
pub fn acp_presets_hint(presets: &[hespa_proto::AcpPresetInfo]) -> String {
    let mut out = String::from(
        "`--engine acp` needs an agent: `--acp-preset <name>` or `--acp-command \"<cmd> <args>\"`.\nBuilt-in presets:",
    );
    for p in presets {
        let state = if p.available {
            format!("found ({} {})", p.command, p.args.join(" "))
        } else {
            format!("not found (`{}` on PATH)", p.command)
        };
        out.push_str(&format!(
            "\n  {:<10} {:<16} {state}",
            p.name, p.display_name
        ));
    }
    out
}

impl From<CliEngineKind> for EngineKind {
    fn from(value: CliEngineKind) -> Self {
        match value {
            CliEngineKind::Claude => Self::ClaudeCode,
            CliEngineKind::Codex => Self::Codex,
            CliEngineKind::Gemini => Self::Gemini,
            CliEngineKind::Antigravity => Self::Antigravity,
            CliEngineKind::Acp | CliEngineKind::OpenaiCompatible => Self::Acp,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliPermissionMode {
    Bypass,
    Manual,
    AcceptEdits,
    Plan,
    DontAsk,
    /// Claude Code classifier-based auto mode (other engines ask like `manual`).
    Auto,
}

impl From<CliPermissionMode> for PermissionMode {
    fn from(value: CliPermissionMode) -> Self {
        match value {
            CliPermissionMode::Bypass => Self::BypassPermissions,
            CliPermissionMode::Manual => Self::Manual,
            CliPermissionMode::AcceptEdits => Self::AcceptEdits,
            CliPermissionMode::Plan => Self::Plan,
            CliPermissionMode::DontAsk => Self::DontAsk,
            CliPermissionMode::Auto => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliJobAction {
    BotPrompt,
    Reminder,
    Digest,
    EvolveA,
    EvolveB,
    Backup,
    PlaybookQueue,
    EpicReport,
    MemoryReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliJobDelivery {
    Silent,
    InboxOnOutput,
    InboxAlways,
    ChannelPush,
    Digest,
}

impl From<CliJobDelivery> for JobDelivery {
    fn from(value: CliJobDelivery) -> Self {
        match value {
            CliJobDelivery::Silent => Self::Silent,
            CliJobDelivery::InboxOnOutput => Self::InboxOnOutput,
            CliJobDelivery::InboxAlways => Self::InboxAlways,
            CliJobDelivery::ChannelPush => Self::ChannelPush,
            CliJobDelivery::Digest => Self::Digest,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliJobKind {
    Cron,
    Every,
    At,
    Heartbeat,
    Webhook,
    FileWatch,
    /// RSS/Atom feed: `<url> [every=30m] [mode=batch|per_item] [max=10]`.
    FeedWatch,
    /// iCalendar URL or `.ics` file: `<source> [every=15m] [lead=60m] [mode=reminder|briefing] [window=24h]`.
    CalendarWatch,
}

impl From<CliJobKind> for JobKind {
    fn from(value: CliJobKind) -> Self {
        match value {
            CliJobKind::Cron => Self::Cron,
            CliJobKind::Every => Self::Every,
            CliJobKind::At => Self::At,
            CliJobKind::Heartbeat => Self::Heartbeat,
            CliJobKind::Webhook => Self::Webhook,
            CliJobKind::FileWatch => Self::FileWatch,
            CliJobKind::FeedWatch => Self::FeedWatch,
            CliJobKind::CalendarWatch => Self::CalendarWatch,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliJobTarget {
    Main,
    Thread,
}

impl From<CliJobTarget> for JobTarget {
    fn from(value: CliJobTarget) -> Self {
        match value {
            CliJobTarget::Main => Self::Main,
            CliJobTarget::Thread => Self::Thread,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliQuotaPolicy {
    Run,
    SkipWhenHigh,
}

impl From<CliQuotaPolicy> for QuotaPolicy {
    fn from(value: CliQuotaPolicy) -> Self {
        match value {
            CliQuotaPolicy::Run => Self::Run,
            CliQuotaPolicy::SkipWhenHigh => Self::SkipWhenHigh,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliLibraryKind {
    Skill,
    Mcp,
}

impl From<CliLibraryKind> for LibraryItemKind {
    fn from(value: CliLibraryKind) -> Self {
        match value {
            CliLibraryKind::Skill => Self::Skill,
            CliLibraryKind::Mcp => Self::Mcp,
        }
    }
}

/// `acp` engines show their agent (`acp:gemini`, `acp:opencode acp`), others their kind.
fn engine_label(bot: &hespa_proto::Bot) -> String {
    if let Some(ep) = bot.openai_endpoint() {
        return format!("endpoint:{}", hespa_proto::endpoint_host(ep.base_url));
    }
    match (&bot.engine, &bot.acp) {
        (EngineKind::Acp, Some(acp)) => match acp.preset_name() {
            Some(preset) if acp.command.trim().is_empty() => format!("acp:{preset}"),
            _ => format!("acp:{}", acp.command_line()),
        },
        (engine, _) => engine.as_str().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_text_lists_every_engine_and_window() {
        use hespa_proto::{EngineQuota, QuotaStats, QuotaStatus, QuotaWindow};
        let now = 1_800_000_000;
        let stats = QuotaStats {
            throttle_pct: 80.0,
            engines: vec![
                EngineQuota {
                    engine: EngineKind::ClaudeCode,
                    windows: vec![
                        QuotaWindow {
                            key: "five_hour".to_owned(),
                            label: "5-hour".to_owned(),
                            used_pct: Some(50.0),
                            resets_at: Some(now + 3_600),
                            observed_at: now - 300,
                            ..QuotaWindow::default()
                        },
                        QuotaWindow {
                            key: "seven_day_opus".to_owned(),
                            label: "Opus weekly".to_owned(),
                            used_pct: Some(100.0),
                            limited: true,
                            stale: true,
                            resets_at: Some(now - 10),
                            observed_at: now - 300,
                            ..QuotaWindow::default()
                        },
                    ],
                    status: QuotaStatus::Ok,
                    reported: true,
                    observed_at: Some(now - 300),
                    ..EngineQuota::default()
                },
                EngineQuota {
                    engine: EngineKind::Codex,
                    account: Some("plus".to_owned()),
                    reported: true,
                    can_refresh: true,
                    error: Some("timed out".to_owned()),
                    ..EngineQuota::default()
                },
                EngineQuota {
                    engine: EngineKind::Antigravity,
                    reported: true,
                    can_refresh: true,
                    ..EngineQuota::default()
                },
                EngineQuota {
                    engine: EngineKind::Gemini,
                    ..EngineQuota::default()
                },
            ],
            ..QuotaStats::default()
        };
        let text = render_quota_text(&stats, now);
        assert!(text.contains("Claude Code"), "{text}");
        assert!(text.contains("observed 5m ago"), "{text}");
        assert!(
            text.contains("[##########----------]   50%  resets "),
            "{text}"
        );
        assert!(
            text.contains("limit reached, reset since observed"),
            "{text}"
        );
        assert!(text.contains("Codex CLI (plus)"), "{text}");
        assert!(text.contains("refresh failed: timed out"), "{text}");
        assert!(text.contains("run `hespa quota --refresh`"), "{text}");
        assert!(
            text.contains("Gemini CLI                   not reported by this engine"),
            "{text}"
        );
        assert_eq!(quota_age(7_200), "2h ago");
    }

    #[test]
    fn steer_outcome_line_follows_the_daemon_decision() {
        assert_eq!(steer_outcome_line(true), "[steered into the running turn]");
        assert_eq!(steer_outcome_line(false), "[queued for next turn]");
    }

    #[test]
    fn attachment_from_path_canonicalizes_and_validates_files() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("hespa-att-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir)?;

        // Missing file errors cleanly.
        assert!(attachment_from_path(&dir.join("missing.png")).is_err());
        // Directory errors cleanly.
        assert!(attachment_from_path(&dir).is_err());

        let image_cases = [
            ("shot.png", "image/png"),
            ("photo.JPG", "image/jpeg"),
            ("photo.jpeg", "image/jpeg"),
            ("anim.webp", "image/webp"),
            ("demo.gif", "image/gif"),
        ];
        for (file, expected_mime) in image_cases {
            let p = dir.join(file);
            fs::write(&p, b"img")?;
            let att = attachment_from_path(&p)?;
            assert!(att.is_image(), "expected image attachment for {file}");
            assert!(Path::new(att.path()).is_absolute());
            assert_eq!(att.media_type(), expected_mime);
            assert!(matches!(att, Attachment::Image { .. }));
        }

        let file_cases = [
            ("report.pdf", "application/pdf"),
            ("metrics.csv", "text/csv"),
            ("diagram.svg", "image/svg+xml"),
            ("bundle.zip", "application/zip"),
        ];
        for (file, expected_mime) in file_cases {
            let p = dir.join(file);
            fs::write(&p, b"doc")?;
            let att = attachment_from_path(&p)?;
            assert!(!att.is_image(), "expected file attachment for {file}");
            assert!(Path::new(att.path()).is_absolute());
            assert_eq!(att.filename(), file);
            assert_eq!(att.media_type(), expected_mime);
            assert!(matches!(att, Attachment::File { size_bytes: 3, .. }));
        }

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn cli_enum_conversions_match_proto() {
        assert_eq!(
            EngineKind::from(CliEngineKind::Claude),
            EngineKind::ClaudeCode
        );
        assert_eq!(EngineKind::from(CliEngineKind::Codex), EngineKind::Codex);
        assert_eq!(EngineKind::from(CliEngineKind::Gemini), EngineKind::Gemini);
        assert_eq!(
            EngineKind::from(CliEngineKind::Antigravity),
            EngineKind::Antigravity
        );
        assert_eq!(
            PermissionMode::from(CliPermissionMode::AcceptEdits),
            PermissionMode::AcceptEdits
        );
        assert_eq!(JobKind::from(CliJobKind::FileWatch), JobKind::FileWatch);
        assert_eq!(JobKind::from(CliJobKind::FeedWatch), JobKind::FeedWatch);
        assert_eq!(
            JobKind::from(CliJobKind::CalendarWatch),
            JobKind::CalendarWatch
        );
        assert_eq!(
            QuotaPolicy::from(CliQuotaPolicy::SkipWhenHigh),
            QuotaPolicy::SkipWhenHigh
        );
        assert_eq!(
            LibraryItemKind::from(CliLibraryKind::Mcp),
            LibraryItemKind::Mcp
        );
    }

    #[test]
    fn parse_cli_remember_args_supports_triple_pipe_and_natural_note() -> Result<()> {
        assert_eq!(
            parse_cli_remember_args(
                "deploy".to_owned(),
                Some("target".to_owned()),
                Some("eu-central-1".to_owned())
            )?,
            (
                "deploy".to_owned(),
                "target".to_owned(),
                "eu-central-1".to_owned()
            )
        );
        assert_eq!(
            parse_cli_remember_args("prefer dark mode".to_owned(), None, None)?,
            (
                "user".to_owned(),
                "note".to_owned(),
                "prefer dark mode".to_owned()
            )
        );
        assert_eq!(
            parse_cli_remember_args("editor | prefers | neovim".to_owned(), None, None)?,
            (
                "editor".to_owned(),
                "prefers".to_owned(),
                "neovim".to_owned()
            )
        );
        assert!(parse_cli_remember_args("only".to_owned(), Some("two".to_owned()), None).is_err());
        Ok(())
    }

    #[test]
    fn task_event_lines_are_compact_and_skip_subagent_prose() {
        let nested = |event: EventPayload| EventPayload::SubagentActivity {
            parent_tool_use_id: "toolu_agent".to_owned(),
            event: Box::new(event),
        };
        assert_eq!(
            task_event_line(&nested(EventPayload::ToolCall {
                tool_use_id: "toolu_sub".to_owned(),
                tool_name: "Bash".to_owned(),
                input: serde_json::json!({}),
            }))
            .as_deref(),
            Some("  [subagent] Bash")
        );
        assert!(
            task_event_line(&nested(EventPayload::AssistantText {
                text: "subagent answer".to_owned(),
                thinking_duration_ms: None,
            }))
            .is_none()
        );
        assert!(
            task_event_line(&nested(EventPayload::ToolResult {
                tool_use_id: "toolu_sub".to_owned(),
                content: "ok".to_owned(),
                is_error: false,
            }))
            .is_none()
        );
        assert_eq!(
            task_event_line(&EventPayload::TaskStarted {
                task_id: "a1".to_owned(),
                tool_use_id: None,
                task_type: "local_agent".to_owned(),
                description: "List and read txt files".to_owned(),
                subagent_type: Some("Explore".to_owned()),
                is_backgrounded: true,
            })
            .as_deref(),
            Some("[task] started (subagent Explore, background): List and read txt files")
        );
        assert_eq!(
            task_event_line(&EventPayload::TaskFinished {
                task_id: "b1".to_owned(),
                tool_use_id: None,
                status: "completed".to_owned(),
                summary: "Background command completed (exit code 0)".to_owned(),
                output_file: None,
                usage: Default::default(),
            })
            .as_deref(),
            Some("[task] completed: Background command completed (exit code 0)")
        );
    }

    #[test]
    fn task_list_and_tool_image_lines_render_for_cli() {
        use hespa_proto::{DeliverableFile, DeliverableKind, TaskListItem, TaskListStatus};
        let items = vec![
            TaskListItem {
                content: "Bump version".to_owned(),
                status: TaskListStatus::Completed,
                active_form: None,
            },
            TaskListItem {
                content: "Tag".to_owned(),
                status: TaskListStatus::InProgress,
                active_form: Some("Tagging".to_owned()),
            },
        ];
        assert_eq!(
            task_list_lines(&items),
            vec![
                "[tasks 1/2]".to_owned(),
                "  [x] Bump version".to_owned(),
                "  [~] Tagging".to_owned(),
            ]
        );
        let file = DeliverableFile {
            id: "abc".to_owned(),
            path: "/data/tool-images/s/abc.png".to_owned(),
            filename: "image-abc.png".to_owned(),
            kind: DeliverableKind::Image,
            mime_type: "image/png".to_owned(),
            size_bytes: 10,
        };
        assert_eq!(
            tool_image_line(&file, Some(4), Some(3)),
            "[image] image-abc.png 4x3 -> /deliverables/abc (/data/tool-images/s/abc.png)"
        );
    }

    #[test]
    fn epic_report_job_action_maps_optional_board() -> Result<()> {
        assert_eq!(
            build_proto_job_action(
                CliJobAction::EpicReport,
                false,
                None,
                None,
                Some(" auth ".to_owned()),
                None,
                None
            )?,
            ProtoJobAction::EpicReport {
                board: Some("auth".to_owned())
            }
        );
        assert_eq!(
            build_proto_job_action(
                CliJobAction::EpicReport,
                false,
                None,
                None,
                None,
                None,
                None
            )?,
            ProtoJobAction::EpicReport { board: None }
        );
        Ok(())
    }
}
