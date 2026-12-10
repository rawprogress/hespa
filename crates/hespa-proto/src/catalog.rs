//! Built-in curated catalog of well-known public MCP servers and skills, plus the
//! onboarding recipe gallery (ready-made routines).
//!
//! Both lists are static data shared by the daemon (availability checks against the
//! daemon host's `PATH` and environment), the CLI, the TUI and the Web PWA. Nothing in
//! here is a hard dependency: every recipe declares the binaries and environment
//! variables it needs, and clients show what is missing together with an install hint.
//!
//! MCP recipe content uses `${VAR}` placeholders instead of secrets. Claude Code and
//! Gemini CLI expand them from the environment themselves; for Codex the daemon expands
//! them when it hands library servers to the engine. No secret is ever stored in the
//! library.

use serde::{Deserialize, Serialize};

use crate::{
    CreateJobSpec, JobAction, JobDelivery, JobKind, JobTarget, LibraryItemKind, QuotaPolicy,
};
use uuid::Uuid;

/// One curated catalog recipe (an MCP server or a skill) that can be added to the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct CatalogRecipe {
    /// Stable id used by `hespa library add <id>` (also the library item name).
    pub id: String,
    pub name: String,
    pub kind: LibraryItemKind,
    pub category: String,
    pub description: String,
    /// Binaries that must be on the daemon host's `PATH`.
    #[serde(default)]
    pub requires_bins: Vec<String>,
    /// Environment variables that must be set (non-empty) for the daemon.
    #[serde(default)]
    pub requires_env: Vec<String>,
    /// Optional environment variables the server understands.
    #[serde(default)]
    pub optional_env: Vec<String>,
    /// One-line install hint for the missing binaries.
    pub install_hint: String,
    /// One-line setup hint (tokens, plugins, accounts).
    pub setup_hint: String,
    pub homepage: String,
    /// Library item content: `.mcp.json` entry JSON for MCP servers, `SKILL.md` for skills.
    pub content: String,
}

/// A catalog recipe together with its live availability on the daemon host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct CatalogEntry {
    pub recipe: CatalogRecipe,
    #[serde(default)]
    pub missing_bins: Vec<String>,
    #[serde(default)]
    pub missing_env: Vec<String>,
    /// `true` when every required binary and environment variable is present.
    pub available: bool,
    /// `true` when a library item with the recipe id as its name already exists.
    pub installed: bool,
}

/// One onboarding gallery recipe: a ready-made routine (job) for an existing bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct GalleryRecipe {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: JobKind,
    /// Schedule spec in the job format (cron expression, interval seconds, webhook label).
    pub spec: String,
    pub prompt: String,
    #[serde(default)]
    pub pre_check_cmd: Option<String>,
    pub delivery: JobDelivery,
    /// Binaries the routine relies on (checked on the daemon host; advisory only).
    #[serde(default)]
    pub requires_bins: Vec<String>,
    /// Human-readable schedule label, e.g. `weekdays 08:00`.
    pub schedule_label: String,
    /// What the routine runs (`bot_prompt` unless the recipe needs no LLM turn).
    #[serde(default)]
    pub action: JobAction,
}

impl GalleryRecipe {
    /// Builds the `CreateJobSpec` that creates this routine on `bot_id`.
    pub fn job_spec(&self, bot_id: Uuid) -> CreateJobSpec {
        CreateJobSpec {
            bot_id,
            name: self.id.clone(),
            kind: self.kind,
            spec: self.spec.clone(),
            prompt: self.prompt.clone(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: self.pre_check_cmd.clone(),
            quota_policy: QuotaPolicy::SkipWhenHigh,
            action: self.action.clone(),
            delivery: self.delivery,
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        }
    }
}

/// A gallery recipe together with its live availability on the daemon host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct GalleryEntry {
    pub recipe: GalleryRecipe,
    #[serde(default)]
    pub missing_bins: Vec<String>,
    pub available: bool,
}

struct McpSeed {
    id: &'static str,
    name: &'static str,
    category: &'static str,
    description: &'static str,
    bins: &'static [&'static str],
    env: &'static [&'static str],
    optional_env: &'static [&'static str],
    install_hint: &'static str,
    setup_hint: &'static str,
    homepage: &'static str,
    content: &'static str,
}

const MCP_SEEDS: &[McpSeed] = &[
    McpSeed {
        id: "github",
        name: "GitHub",
        category: "Development",
        description: "Official GitHub MCP server: repositories, issues, pull requests, Actions.",
        bins: &["docker"],
        env: &["GITHUB_PERSONAL_ACCESS_TOKEN"],
        optional_env: &["GITHUB_HOST", "GITHUB_TOOLSETS"],
        install_hint: "Install Docker (Docker Desktop, OrbStack, Colima or docker-ce)",
        setup_hint: "Create a fine-grained personal access token and export GITHUB_PERSONAL_ACCESS_TOKEN",
        homepage: "https://github.com/github/github-mcp-server",
        content: r#"{"command":"docker","args":["run","-i","--rm","-e","GITHUB_PERSONAL_ACCESS_TOKEN","ghcr.io/github/github-mcp-server"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_PERSONAL_ACCESS_TOKEN}"}}"#,
    },
    McpSeed {
        id: "playwright",
        name: "Playwright browser",
        category: "Browser",
        description: "Official Playwright MCP server: drive a real browser (navigate, click, fill, screenshot).",
        bins: &["npx"],
        env: &[],
        optional_env: &[],
        install_hint: "Install Node.js 20+ (provides npx)",
        setup_hint: "No account needed; browsers download on first use",
        homepage: "https://github.com/microsoft/playwright-mcp",
        content: r#"{"command":"npx","args":["@playwright/mcp@latest","--isolated"]}"#,
    },
    McpSeed {
        id: "home-assistant",
        name: "Home Assistant",
        category: "Home",
        description: "Home Assistant's built-in MCP server (Assist API) through the mcp-proxy stdio bridge.",
        bins: &["mcp-proxy"],
        env: &["HA_URL", "HA_TOKEN"],
        optional_env: &[],
        install_hint: "uv tool install mcp-proxy",
        setup_hint: "Enable the Model Context Protocol Server integration, export HA_URL (e.g. http://homeassistant.local:8123) and a long-lived access token as HA_TOKEN",
        homepage: "https://www.home-assistant.io/integrations/mcp_server/",
        content: r#"{"command":"mcp-proxy","args":["--transport=streamablehttp","--stateless","${HA_URL}/api/mcp"],"env":{"API_ACCESS_TOKEN":"${HA_TOKEN}"}}"#,
    },
    McpSeed {
        id: "obsidian",
        name: "Obsidian vault",
        category: "Notes",
        description: "Read, search and edit notes in an Obsidian vault via the Local REST API plugin.",
        bins: &["uvx"],
        env: &["OBSIDIAN_API_KEY"],
        optional_env: &["OBSIDIAN_HOST", "OBSIDIAN_PORT"],
        install_hint: "Install uv (provides uvx): https://docs.astral.sh/uv/",
        setup_hint: "Install the Obsidian Local REST API plugin and export its key as OBSIDIAN_API_KEY",
        homepage: "https://github.com/MarkusPfundstein/mcp-obsidian",
        content: r#"{"command":"uvx","args":["mcp-obsidian"],"env":{"OBSIDIAN_API_KEY":"${OBSIDIAN_API_KEY}"}}"#,
    },
    McpSeed {
        id: "google-calendar",
        name: "Google Calendar",
        category: "Calendar",
        description: "List, search, create and update Google Calendar events.",
        bins: &["npx"],
        env: &["GOOGLE_OAUTH_CREDENTIALS"],
        optional_env: &["GOOGLE_CALENDAR_MCP_TOKEN_PATH"],
        install_hint: "Install Node.js 20+ (provides npx)",
        setup_hint: "Create a Desktop OAuth client in Google Cloud, export the key file path as GOOGLE_OAUTH_CREDENTIALS, then run `npx @cocal/google-calendar-mcp auth` once",
        homepage: "https://github.com/nspady/google-calendar-mcp",
        content: r#"{"command":"npx","args":["@cocal/google-calendar-mcp"],"env":{"GOOGLE_OAUTH_CREDENTIALS":"${GOOGLE_OAUTH_CREDENTIALS}"}}"#,
    },
    McpSeed {
        id: "caldav",
        name: "CalDAV calendars",
        category: "Calendar",
        description: "Any CalDAV calendar (Nextcloud, Fastmail, iCloud, Radicale): list and create events.",
        bins: &["npx"],
        env: &["CALDAV_BASE_URL", "CALDAV_USERNAME", "CALDAV_PASSWORD"],
        optional_env: &[],
        install_hint: "Install Node.js 20+ (provides npx)",
        setup_hint: "Export CALDAV_BASE_URL, CALDAV_USERNAME and an app-specific CALDAV_PASSWORD",
        homepage: "https://github.com/dominik1001/caldav-mcp",
        content: r#"{"command":"npx","args":["-y","caldav-mcp"],"env":{"CALDAV_BASE_URL":"${CALDAV_BASE_URL}","CALDAV_USERNAME":"${CALDAV_USERNAME}","CALDAV_PASSWORD":"${CALDAV_PASSWORD}"}}"#,
    },
    McpSeed {
        id: "email",
        name: "IMAP/SMTP mail",
        category: "Mail",
        description: "Read and search mail over IMAP and send over SMTP (one account).",
        bins: &["uvx"],
        env: &[
            "MCP_EMAIL_SERVER_EMAIL_ADDRESS",
            "MCP_EMAIL_SERVER_PASSWORD",
            "MCP_EMAIL_SERVER_IMAP_HOST",
        ],
        optional_env: &[
            "MCP_EMAIL_SERVER_SMTP_HOST",
            "MCP_EMAIL_SERVER_USER_NAME",
            "MCP_EMAIL_SERVER_ALLOWED_RECIPIENTS",
        ],
        install_hint: "Install uv (provides uvx): https://docs.astral.sh/uv/",
        setup_hint: "Export MCP_EMAIL_SERVER_EMAIL_ADDRESS, an app password as MCP_EMAIL_SERVER_PASSWORD and MCP_EMAIL_SERVER_IMAP_HOST (plus MCP_EMAIL_SERVER_SMTP_HOST to send)",
        homepage: "https://github.com/ai-zerolab/mcp-email-server",
        content: r#"{"command":"uvx","args":["mcp-email-server@latest","stdio"],"env":{"MCP_EMAIL_SERVER_EMAIL_ADDRESS":"${MCP_EMAIL_SERVER_EMAIL_ADDRESS}","MCP_EMAIL_SERVER_PASSWORD":"${MCP_EMAIL_SERVER_PASSWORD}","MCP_EMAIL_SERVER_IMAP_HOST":"${MCP_EMAIL_SERVER_IMAP_HOST}","MCP_EMAIL_SERVER_SMTP_HOST":"${MCP_EMAIL_SERVER_SMTP_HOST}"}}"#,
    },
];

const SERVER_HEALTH_SKILL: &str = "---
name: server-health
description: Check a Linux or macOS host for full disks, failed systemd units, unhealthy containers and expiring TLS certificates.
metadata:
  requires:
    bins: [df]
---

# Server health check

Run read-only checks and report only problems, most severe first.

1. Disk: `df -hP` and flag filesystems at or above 90% use.
2. Services (Linux): `systemctl --failed --no-legend` when `systemctl` exists.
3. Containers: `docker ps -a --filter health=unhealthy` and `docker ps -a --filter status=exited`
   when `docker` (or `podman`) exists.
4. Certificates: for readable `/etc/letsencrypt/live/*/cert.pem` files run
   `openssl x509 -enddate -noout -in <file>` and flag anything expiring within 14 days.

Never restart services, prune containers or change files on your own; propose the fix and
the exact command instead. If nothing is wrong, call the `nothing_to_do` tool.
";

/// The built-in curated catalog (well-known public MCP servers plus bundled skills).
pub fn builtin_catalog() -> Vec<CatalogRecipe> {
    let owned = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let mut out: Vec<CatalogRecipe> = MCP_SEEDS
        .iter()
        .map(|seed| CatalogRecipe {
            id: seed.id.to_owned(),
            name: seed.name.to_owned(),
            kind: LibraryItemKind::Mcp,
            category: seed.category.to_owned(),
            description: seed.description.to_owned(),
            requires_bins: owned(seed.bins),
            requires_env: owned(seed.env),
            optional_env: owned(seed.optional_env),
            install_hint: seed.install_hint.to_owned(),
            setup_hint: seed.setup_hint.to_owned(),
            homepage: seed.homepage.to_owned(),
            content: seed.content.to_owned(),
        })
        .collect();
    out.push(CatalogRecipe {
        id: "server-health".to_owned(),
        name: "Server health checks".to_owned(),
        kind: LibraryItemKind::Skill,
        category: "Ops".to_owned(),
        description:
            "Skill: disk, systemd, container and certificate checks that report only problems."
                .to_owned(),
        requires_bins: vec!["df".to_owned()],
        requires_env: Vec::new(),
        optional_env: Vec::new(),
        install_hint: "Uses standard system tools (df, systemctl, docker, openssl) when present"
            .to_owned(),
        setup_hint: "No setup needed".to_owned(),
        homepage: "https://github.com/rawprogress/hespa".to_owned(),
        content: SERVER_HEALTH_SKILL.to_owned(),
    });
    out
}

/// Looks up a catalog recipe by id (case-insensitive).
pub fn find_catalog_recipe(id: &str) -> Option<CatalogRecipe> {
    let needle = id.trim().to_ascii_lowercase();
    builtin_catalog().into_iter().find(|r| r.id == needle)
}

/// Evaluates `recipe` against host probes. `installed_names` are the current library
/// item names.
pub fn evaluate_catalog_recipe(
    recipe: CatalogRecipe,
    has_bin: &dyn Fn(&str) -> bool,
    has_env: &dyn Fn(&str) -> bool,
    installed_names: &[String],
) -> CatalogEntry {
    let missing_bins: Vec<String> = recipe
        .requires_bins
        .iter()
        .filter(|b| !has_bin(b))
        .cloned()
        .collect();
    let missing_env: Vec<String> = recipe
        .requires_env
        .iter()
        .filter(|e| !has_env(e))
        .cloned()
        .collect();
    let installed = installed_names
        .iter()
        .any(|n| n.eq_ignore_ascii_case(&recipe.id));
    CatalogEntry {
        available: missing_bins.is_empty() && missing_env.is_empty(),
        missing_bins,
        missing_env,
        installed,
        recipe,
    }
}

/// Evaluates a gallery recipe against a binary probe.
pub fn evaluate_gallery_recipe(
    recipe: GalleryRecipe,
    has_bin: &dyn Fn(&str) -> bool,
) -> GalleryEntry {
    let missing_bins: Vec<String> = recipe
        .requires_bins
        .iter()
        .filter(|b| !has_bin(b))
        .cloned()
        .collect();
    GalleryEntry {
        available: missing_bins.is_empty(),
        missing_bins,
        recipe,
    }
}

const HOME_SERVER_PRE_CHECK: &str = "df -P | awk 'NR>1 && $5+0 >= 90 {print \"disk \" $6 \" \" $5}'; \
if command -v systemctl >/dev/null 2>&1; then systemctl --failed --no-legend --plain 2>/dev/null | awk 'NF {print \"unit \" $1 \" failed\"}'; fi; \
if command -v docker >/dev/null 2>&1; then docker ps -a --filter health=unhealthy --format 'container {{.Names}} unhealthy' 2>/dev/null; docker ps -a --filter status=exited --format 'container {{.Names}} exited' 2>/dev/null; fi; \
for c in /etc/letsencrypt/live/*/cert.pem; do if [ -r \"$c\" ] && command -v openssl >/dev/null 2>&1 && ! openssl x509 -checkend 1209600 -noout -in \"$c\" >/dev/null 2>&1; then echo \"cert $c expires within 14 days\"; fi; done; true";

/// The onboarding recipe gallery: ready-made routines a new user can pick in one step.
pub fn builtin_gallery() -> Vec<GalleryRecipe> {
    vec![
        GalleryRecipe {
            id: "morning-briefing".to_owned(),
            name: "Morning briefing".to_owned(),
            description: "Weekday 08:00 summary: what changed in the workspace, open Inbox items and today's priorities.".to_owned(),
            kind: JobKind::Cron,
            spec: "0 8 * * 1-5".to_owned(),
            prompt: "Morning briefing. Summarize in at most 15 lines: (1) what changed in this workspace since yesterday (recent git commits, new TODO/FIXME notes), (2) anything waiting for me (failed routines, open questions), (3) a short list of suggested priorities for today. If calendar or mail tools are available, include today's events and important unread mail. Be concise and concrete.".to_owned(),
            pre_check_cmd: None,
            delivery: JobDelivery::InboxAlways,
            requires_bins: vec!["git".to_owned()],
            schedule_label: "weekdays 08:00".to_owned(),
            action: JobAction::BotPrompt,
        },
        GalleryRecipe {
            id: "ci-triage".to_owned(),
            name: "CI triage".to_owned(),
            description: "Every 30 minutes: when the latest CI run on the default branch failed, find the root cause and propose a fix.".to_owned(),
            kind: JobKind::Every,
            spec: "1800".to_owned(),
            prompt: "CI triage. The latest CI run of this repository failed. Inspect it with `gh run list --limit 5` and `gh run view <id> --log-failed`, identify the root cause (flaky test, real regression, infrastructure) and propose a minimal fix with the exact files and changes. Do not push or merge. If the failure is already fixed on the default branch, call the `nothing_to_do` tool.".to_owned(),
            pre_check_cmd: Some("gh run list --limit 1 --json conclusion -q '.[0].conclusion' 2>/dev/null | grep -qx failure && echo failed; true".to_owned()),
            delivery: JobDelivery::InboxOnOutput,
            requires_bins: vec!["gh".to_owned()],
            schedule_label: "every 30 min (only wakes on a red run)".to_owned(),
            action: JobAction::BotPrompt,
        },
        GalleryRecipe {
            id: "dependency-audit".to_owned(),
            name: "Dependency audit".to_owned(),
            description: "Mondays 09:00: run the ecosystem's audit tools and report vulnerable or badly outdated dependencies.".to_owned(),
            kind: JobKind::Cron,
            spec: "0 9 * * 1".to_owned(),
            prompt: "Dependency audit. Detect the ecosystems in this workspace (Cargo.toml, package.json, pyproject.toml/requirements.txt, go.mod, ...) and run the matching audit tools that are installed (for example `cargo audit`, `npm audit --omit=dev`, `pnpm audit`, `pip-audit`, `govulncheck ./...`). Report vulnerable dependencies with severity, the fixed version and the upgrade command, then notable outdated major versions. Do not change files. If nothing needs attention, call the `nothing_to_do` tool.".to_owned(),
            pre_check_cmd: None,
            delivery: JobDelivery::InboxOnOutput,
            requires_bins: Vec::new(),
            schedule_label: "Mondays 09:00".to_owned(),
            action: JobAction::BotPrompt,
        },
        GalleryRecipe {
            id: "pr-review".to_owned(),
            name: "PR review via webhook".to_owned(),
            description: "Webhook-triggered: review a pull request when your forge (GitHub, Gitea, GitLab, CI) posts an event.".to_owned(),
            kind: JobKind::Webhook,
            spec: "pr-review".to_owned(),
            prompt: "Pull request review. The webhook payload below describes a pull request event. Find the PR number and repository in it, fetch the change (for GitHub: `gh pr view <n> --json title,body,files` and `gh pr diff <n>`) and review it for correctness bugs, missing tests and risky changes. Reply with a short verdict and a numbered list of concrete findings with file:line references. Do not push, approve or merge.".to_owned(),
            pre_check_cmd: None,
            delivery: JobDelivery::InboxAlways,
            requires_bins: vec!["gh".to_owned()],
            schedule_label: "on webhook POST".to_owned(),
            action: JobAction::BotPrompt,
        },
        GalleryRecipe {
            id: "home-server-checks".to_owned(),
            name: "Home-server checks".to_owned(),
            description: "Every 6 hours: disk usage, failed systemd units, unhealthy containers and expiring certificates. Wakes the bot only when something is wrong.".to_owned(),
            kind: JobKind::Cron,
            spec: "0 */6 * * *".to_owned(),
            prompt: "Home-server check. The pre-check output above lists problems found on this host (full disks, failed units, unhealthy or exited containers, certificates expiring soon). For each one, investigate read-only (logs, `journalctl -u <unit> -n 50`, `docker logs --tail 50 <name>`), explain the likely cause and propose the exact fix command. Never restart, prune or delete anything yourself.".to_owned(),
            pre_check_cmd: Some(HOME_SERVER_PRE_CHECK.to_owned()),
            delivery: JobDelivery::InboxOnOutput,
            requires_bins: vec!["df".to_owned()],
            schedule_label: "every 6 h (only wakes on problems)".to_owned(),
            action: JobAction::BotPrompt,
        },
        GalleryRecipe {
            id: "memory-review".to_owned(),
            name: "Weekly memory review".to_owned(),
            description: "Mondays 09:00: flags contradicting, low-confidence and stale memory facts and posts them to the Inbox, so long-term memory stays correct (no LLM call).".to_owned(),
            kind: JobKind::Cron,
            spec: "0 9 * * 1".to_owned(),
            prompt: String::new(),
            pre_check_cmd: None,
            delivery: JobDelivery::InboxOnOutput,
            requires_bins: Vec::new(),
            schedule_label: "Mondays 09:00".to_owned(),
            action: JobAction::MemoryReview,
        },
    ]
}

/// Looks up a gallery recipe by id (case-insensitive).
pub fn find_gallery_recipe(id: &str) -> Option<GalleryRecipe> {
    let needle = id.trim().to_ascii_lowercase();
    builtin_gallery().into_iter().find(|r| r.id == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_mcp_contents_are_json_objects_without_secrets() {
        let catalog = builtin_catalog();
        assert!(catalog.len() >= 7);
        let mut ids = std::collections::HashSet::new();
        for recipe in &catalog {
            assert!(ids.insert(recipe.id.clone()), "duplicate id {}", recipe.id);
            assert!(recipe.homepage.starts_with("https://"));
            if recipe.kind == LibraryItemKind::Mcp {
                let value: serde_json::Value =
                    serde_json::from_str(&recipe.content).expect("valid JSON");
                assert!(value.is_object(), "{} content must be an object", recipe.id);
                // Every required env var is referenced as a placeholder, never inlined.
                for var in &recipe.requires_env {
                    assert!(
                        recipe.content.contains(&format!("${{{var}}}")),
                        "{} must reference ${{{var}}}",
                        recipe.id
                    );
                }
            } else {
                assert!(recipe.content.starts_with("---\nname: "));
            }
        }
        for wanted in [
            "github",
            "playwright",
            "home-assistant",
            "obsidian",
            "google-calendar",
            "caldav",
            "email",
        ] {
            assert!(find_catalog_recipe(wanted).is_some(), "missing {wanted}");
        }
    }

    #[test]
    fn evaluate_reports_missing_bins_env_and_installed_state() {
        let recipe = find_catalog_recipe("GitHub").expect("github recipe");
        let entry = evaluate_catalog_recipe(recipe.clone(), &|_| false, &|_| false, &[]);
        assert!(!entry.available);
        assert_eq!(entry.missing_bins, vec!["docker".to_owned()]);
        assert_eq!(
            entry.missing_env,
            vec!["GITHUB_PERSONAL_ACCESS_TOKEN".to_owned()]
        );
        assert!(!entry.installed);

        let entry = evaluate_catalog_recipe(recipe, &|_| true, &|_| true, &["github".to_owned()]);
        assert!(entry.available);
        assert!(entry.installed);
        assert!(entry.missing_bins.is_empty() && entry.missing_env.is_empty());
    }

    #[test]
    fn gallery_recipes_build_valid_jobs() {
        let gallery = builtin_gallery();
        for wanted in [
            "morning-briefing",
            "ci-triage",
            "dependency-audit",
            "pr-review",
            "home-server-checks",
            "memory-review",
        ] {
            assert!(find_gallery_recipe(wanted).is_some(), "missing {wanted}");
        }
        let bot = Uuid::new_v4();
        for recipe in gallery {
            let spec = recipe.job_spec(bot);
            assert_eq!(spec.bot_id, bot);
            assert_eq!(spec.name, recipe.id);
            assert_eq!(spec.action, recipe.action);
            if spec.action == JobAction::BotPrompt {
                assert!(!spec.prompt.trim().is_empty());
            }
            match spec.kind {
                JobKind::Cron => assert_eq!(spec.spec.split_whitespace().count(), 5),
                JobKind::Every => assert!(spec.spec.parse::<u64>().is_ok_and(|s| s > 0)),
                JobKind::Webhook => assert!(!spec.spec.is_empty()),
                other => panic!("unexpected kind {other:?}"),
            }
            if let Some(pre) = &spec.pre_check_cmd {
                assert!(pre.trim_end().ends_with("true"), "pre-check must exit 0");
            }
        }
        let entry = evaluate_gallery_recipe(find_gallery_recipe("ci-triage").expect("ci"), &|b| {
            b != "gh"
        });
        assert!(!entry.available);
        assert_eq!(entry.missing_bins, vec!["gh".to_owned()]);
    }
}
