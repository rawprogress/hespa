//! Hermes Agent importer.
//!
//! Layout (public Hermes docs/source): home `$HERMES_HOME`, else `~/.hermes`; profiles in
//! `profiles/<name>/` (active one named in `active_profile`); `config.yaml` + `.env`;
//! persona in `SOUL.md` (skipped when it is the seeded default) and `personalities`;
//! memory in `memories/MEMORY.md` + `memories/USER.md` (entries separated by `§`);
//! skills in `skills/<category>/<name>/SKILL.md` (bundled ones listed in
//! `skills/.bundled_manifest`); cron jobs in `cron/jobs.json`; channel tokens and
//! allowlists in `.env` (`TELEGRAM_BOT_TOKEN`, `TELEGRAM_ALLOWED_USERS`, …); MCP servers
//! under `mcp_servers`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use hespa_proto::{JobDelivery, JobKind};
use serde_json::Value;

use super::common;
use super::openclaw::{default_token_names, planned_token};
use super::text::{self, Note};
use super::{
    ChannelKind, ImportPlan, ImportSource, ParseOptions, PlannedBot, PlannedChannel, PlannedJob,
    TokenSource, engine_for_model,
};

/// Resolves the Hermes home (profile-aware).
pub fn discover_root(path: Option<&Path>, profile: Option<&str>) -> Result<PathBuf> {
    let base = if let Some(p) = path {
        p.to_path_buf()
    } else if let Some(h) = std::env::var_os("HERMES_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(h)
    } else {
        directories::BaseDirs::new()
            .map(|b| b.home_dir().join(".hermes"))
            .context("could not resolve home directory")?
    };
    if !base.is_dir() {
        bail!(
            "no Hermes home at {} (pass the path: `hespa import hermes <dir>`)",
            base.display()
        );
    }
    let profile = profile.map(str::to_owned).or_else(|| {
        text::read_text(&base.join("active_profile"))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });
    match profile.filter(|p| p != "default") {
        Some(p) => {
            let dir = base.join("profiles").join(&p);
            if dir.is_dir() {
                Ok(dir)
            } else {
                bail!("Hermes profile `{p}` not found at {}", dir.display())
            }
        }
        None => Ok(base),
    }
}

fn load_yaml(path: &Path) -> Result<Value> {
    let Some(raw) = text::read_text(path) else {
        return Ok(Value::Null);
    };
    if raw.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_norway::from_str::<Value>(&raw)
        .with_context(|| format!("invalid YAML in {}", path.display()))
}

/// `true` for an empty, comment-only or seeded default `SOUL.md`.
fn is_default_soul(soul: &str) -> bool {
    let cleaned = text::strip_html_comments(soul);
    let body: String = cleaned
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let body = body.trim();
    body.is_empty() || body.starts_with("You are Hermes Agent, built by Nous Research")
}

/// `§`-separated memory entries.
fn memory_entries(raw: &str) -> Vec<String> {
    raw.split('§')
        .map(|e| e.trim().to_owned())
        .filter(|e| !e.is_empty())
        .collect()
}

fn personality_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_owned()),
        Value::Object(o) => {
            let mut parts = Vec::new();
            for key in ["system_prompt", "description", "tone", "style"] {
                if let Some(s) = o.get(key).and_then(Value::as_str) {
                    let s = s.trim();
                    if !s.is_empty() {
                        parts.push(if key == "system_prompt" || key == "description" {
                            s.to_owned()
                        } else {
                            format!("{}: {s}", capitalize(key))
                        });
                    }
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// Builds the import plan for the Hermes home `root`.
pub fn build_plan(root: &Path, opts: &ParseOptions) -> Result<ImportPlan> {
    let mut plan = ImportPlan::new(ImportSource::Hermes, root.to_path_buf());
    let cfg = load_yaml(&root.join("config.yaml"))?;
    let env = text::parse_env_file(&text::read_text(&root.join(".env")).unwrap_or_default());

    let profile_name = root
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "profiles"))
        .and_then(|_| root.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    let bot_name = match (&opts.bot_name, &profile_name) {
        (Some(n), _) => text::slug(n, "hermes"),
        (None, Some(p)) => text::slug(&format!("hermes-{p}"), "hermes"),
        (None, None) => "hermes".to_owned(),
    };

    // Persona: SOUL.md (unless seeded default) + selected personality + system prompt.
    let mut persona_parts: Vec<String> = Vec::new();
    let mut files: Vec<(String, String)> = Vec::new();
    if let Some(soul) = text::read_text(&root.join("SOUL.md")) {
        files.push(("SOUL.md".to_owned(), soul.clone()));
        if is_default_soul(&soul) {
            plan.skip("SOUL.md", "unchanged Hermes default persona");
        } else {
            persona_parts.push(text::strip_html_comments(&soul).trim().to_owned());
        }
    }
    let personality = cfg
        .get("display")
        .and_then(|d| d.get("personality"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(name) = personality.filter(|n| !n.is_empty() && n != "default") {
        let found = cfg
            .get("personalities")
            .and_then(|p| p.get(&name))
            .or_else(|| {
                cfg.get("agent")
                    .and_then(|a| a.get("personalities"))
                    .and_then(|p| p.get(&name))
            })
            .and_then(personality_text);
        match found {
            Some(t) => persona_parts.push(t),
            None => plan.skip(
                format!("personality `{name}`"),
                "a Hermes built-in personality (text not stored in your config)",
            ),
        }
    }
    if let Some(sp) = cfg
        .get("agent")
        .and_then(|a| a.get("system_prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        persona_parts.push(sp.to_owned());
    }

    // Memory.
    let mem_dir = root.join("memories");
    if let Some(raw) = text::read_text(&mem_dir.join("MEMORY.md")) {
        files.push(("MEMORY.md".to_owned(), raw.clone()));
        let notes: Vec<Note> = memory_entries(&raw).into_iter().map(Note::Text).collect();
        common::add_note_facts(&mut plan, Some(&bot_name), &bot_name, notes);
    }
    if let Some(raw) = text::read_text(&mem_dir.join("USER.md")) {
        files.push(("USER.md".to_owned(), raw.clone()));
        let notes: Vec<Note> = memory_entries(&raw).into_iter().map(Note::Text).collect();
        common::add_note_facts(&mut plan, None, "user", notes);
    }

    // Model → engine.
    let (model, provider) = match cfg.get("model") {
        Some(Value::String(s)) => (Some(s.clone()), None),
        Some(Value::Object(o)) => (
            o.get("default").and_then(Value::as_str).map(str::to_owned),
            o.get("provider").and_then(Value::as_str).map(str::to_owned),
        ),
        _ => (None, None),
    };
    let engine = opts
        .engine
        .unwrap_or_else(|| engine_for_model(model.as_deref(), provider.as_deref()));
    if model.is_some() || provider.is_some() {
        plan.notes.push(format!(
            "Hermes used {}{}; Hespa bots run through engine CLIs with their own model choice (change it with `hespa bot update {bot_name} --model …`)",
            provider.as_deref().map(|p| format!("{p} / ")).unwrap_or_default(),
            model.as_deref().unwrap_or("its default model")
        ));
    }
    plan.bots.push(PlannedBot {
        name: bot_name.clone(),
        engine,
        persona: persona_parts.join("\n\n"),
        source_model: model,
        files,
    });
    let assign = vec![bot_name.clone()];

    // Skills (skip bundled ones).
    let skills_dir = root.join("skills");
    let bundled: HashSet<String> = text::read_text(&skills_dir.join(".bundled_manifest"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split(':').next())
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .collect();
    common::add_skills(
        &mut plan,
        &skills_dir,
        &assign,
        "hermes skills",
        &bundled,
        "bundled with Hermes (not your own)",
    );

    // MCP servers.
    if let Some(servers) = cfg.get("mcp_servers").and_then(Value::as_object) {
        for (name, def) in servers {
            common::add_mcp_server(
                &mut plan,
                name,
                def,
                &assign,
                opts.include_secrets,
                "config.yaml mcp_servers",
            );
        }
    }

    // Cron jobs.
    if let Some(raw) = text::read_text(&root.join("cron").join("jobs.json")) {
        match serde_json::from_str::<Value>(&raw) {
            Ok(v) => {
                let jobs: Vec<Value> = match &v {
                    Value::Array(a) => a.clone(),
                    Value::Object(o) => match o.get("jobs") {
                        Some(Value::Array(a)) => a.clone(),
                        Some(Value::Object(m)) => m.values().cloned().collect(),
                        _ => o
                            .values()
                            .filter(|j| j.get("schedule").is_some())
                            .cloned()
                            .collect(),
                    },
                    _ => Vec::new(),
                };
                for job in jobs {
                    map_job(&mut plan, &job, &bot_name);
                }
            }
            Err(err) => plan.skip("cron/jobs.json", format!("invalid JSON: {err}")),
        }
    }

    // Channels from .env (+ config.yaml platform blocks).
    for kind in [
        ChannelKind::Telegram,
        ChannelKind::Discord,
        ChannelKind::Slack,
    ] {
        map_channel(&mut plan, kind, &env, &cfg, &bot_name, opts.include_secrets);
    }
    for (key, label) in [
        ("WHATSAPP_ENABLED", "WhatsApp"),
        ("SIGNAL_ACCOUNT", "Signal"),
        ("MATRIX_HOMESERVER", "Matrix"),
    ] {
        if env.contains_key(key) {
            plan.skip(
                format!("{label} channel"),
                "Hespa bridges Telegram, Discord and Slack only",
            );
        }
    }
    Ok(plan)
}

fn map_job(plan: &mut ImportPlan, job: &Value, bot: &str) {
    let label = job
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| job.get("id").and_then(Value::as_str))
        .unwrap_or("cron job")
        .to_owned();
    let what = format!("cron job `{label}`");
    let Some(mut prompt) = job
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
    else {
        plan.skip(what, "no prompt");
        return;
    };
    let skills = text::string_list(job.get("skills"));
    if !skills.is_empty() {
        prompt.push_str(&format!("\n\nUse these skills: {}.", skills.join(", ")));
    }
    if let Some(Value::Object(rep)) = job.get("repeat")
        && let (Some(times), Some(done)) = (
            rep.get("times").and_then(Value::as_u64),
            rep.get("completed").and_then(Value::as_u64),
        )
    {
        if done >= times {
            plan.skip(what, "all repetitions already completed");
            return;
        }
        plan.notes.push(format!(
            "{what}: limited to {times} runs in Hermes ({done} done); the Hespa routine repeats until you disable it"
        ));
    }
    let schedule = job.get("schedule").cloned().unwrap_or(Value::Null);
    let (kind, spec) = match &schedule {
        Value::String(expr) => (JobKind::Cron, expr.trim().to_owned()),
        Value::Object(s) => match s.get("kind").and_then(Value::as_str) {
            Some("cron") => match s.get("expr").and_then(Value::as_str) {
                Some(e) => (JobKind::Cron, e.trim().to_owned()),
                None => {
                    plan.skip(what, "cron schedule without `expr`");
                    return;
                }
            },
            Some("interval") => {
                let minutes = s.get("minutes").and_then(Value::as_u64).unwrap_or(0);
                if minutes == 0 {
                    plan.skip(what, "interval without `minutes`");
                    return;
                }
                (JobKind::Every, (minutes * 60).to_string())
            }
            Some("once") => {
                let at = s.get("run_at").and_then(Value::as_str).unwrap_or("");
                match DateTime::parse_from_rfc3339(at) {
                    Ok(t) if t.with_timezone(&Utc) > Utc::now() => {
                        (JobKind::At, t.with_timezone(&Utc).to_rfc3339())
                    }
                    Ok(_) => {
                        plan.skip(what, "one-shot time is in the past");
                        return;
                    }
                    Err(_) => {
                        plan.skip(what, format!("unparseable one-shot time `{at}`"));
                        return;
                    }
                }
            }
            other => {
                plan.skip(
                    what,
                    format!("schedule kind `{}` not supported", other.unwrap_or("?")),
                );
                return;
            }
        },
        _ => {
            plan.skip(what, "no schedule");
            return;
        }
    };
    let delivery = match job.get("deliver").and_then(Value::as_str) {
        Some("local") => JobDelivery::InboxOnOutput,
        Some(_) => JobDelivery::ChannelPush,
        None => JobDelivery::InboxOnOutput,
    };
    if let Some(wd) = job.get("workdir").and_then(Value::as_str) {
        plan.notes.push(format!(
            "{what}: Hermes ran it in {wd}; the Hespa routine runs in the bot workspace"
        ));
    }
    let enabled = job.get("enabled").and_then(Value::as_bool).unwrap_or(true)
        && job.get("state").and_then(Value::as_str) != Some("paused");
    plan.jobs.push(PlannedJob {
        bot: bot.to_owned(),
        name: text::slug(&label, "hermes-job"),
        kind,
        spec,
        prompt,
        enabled,
        delivery,
        use_local_tz: true,
        timezone: None,
    });
}

fn env_list(env: &HashMap<String, String>, key: &str) -> Vec<String> {
    env.get(key)
        .map(|v| {
            v.split(',')
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty() && p != "*")
                .collect()
        })
        .unwrap_or_default()
}

fn platform_block<'a>(cfg: &'a Value, key: &str) -> Option<&'a Value> {
    cfg.get("platforms")
        .and_then(|p| p.get(key))
        .or_else(|| {
            cfg.get("gateway")
                .and_then(|g| g.get("platforms"))
                .and_then(|p| p.get(key))
        })
        .or_else(|| cfg.get("gateway").and_then(|g| g.get(key)))
}

fn hermes_token(
    env: &HashMap<String, String>,
    block_token: Option<&str>,
    var: &str,
    include_secrets: bool,
) -> Option<TokenSource> {
    if let Some(t) = block_token.filter(|t| !t.trim().is_empty()) {
        if let Some(v) = text::env_ref(t) {
            return Some(TokenSource::Env { var: v });
        }
        return Some(TokenSource::Literal {
            value: include_secrets.then(|| t.trim().to_owned()),
        });
    }
    env.get(var)
        .filter(|v| !v.trim().is_empty())
        .map(|v| TokenSource::Literal {
            value: include_secrets.then(|| v.trim().to_owned()),
        })
}

fn map_channel(
    plan: &mut ImportPlan,
    kind: ChannelKind,
    env: &HashMap<String, String>,
    cfg: &Value,
    default_bot: &str,
    include_secrets: bool,
) {
    let (prefix, key) = match kind {
        ChannelKind::Telegram => ("TELEGRAM", "telegram"),
        ChannelKind::Discord => ("DISCORD", "discord"),
        ChannelKind::Slack => ("SLACK", "slack"),
    };
    let block = platform_block(cfg, key);
    if block
        .and_then(|b| b.get("enabled"))
        .and_then(Value::as_bool)
        == Some(false)
    {
        plan.skip(
            format!("{} channel", kind.label()),
            "disabled in the source",
        );
        return;
    }
    let block_token = block.and_then(|b| b.get("token")).and_then(Value::as_str);
    let bot_token = hermes_token(
        env,
        block_token,
        &format!("{prefix}_BOT_TOKEN"),
        include_secrets,
    );
    let app_token = (kind == ChannelKind::Slack)
        .then(|| hermes_token(env, None, "SLACK_APP_TOKEN", include_secrets))
        .flatten();
    if bot_token.is_none() {
        return; // channel not configured
    }
    let mut chats: Vec<String> = Vec::new();
    let mut users: Vec<String> = Vec::new();
    let allowed_users = env_list(env, &format!("{prefix}_ALLOWED_USERS"));
    let gateway_users = env_list(env, "GATEWAY_ALLOWED_USERS");
    let home = env
        .get(&format!("{prefix}_HOME_CHANNEL"))
        .cloned()
        .or_else(|| {
            block.and_then(|b| b.get("home_channel")).and_then(|h| {
                h.as_str()
                    .map(str::to_owned)
                    .or_else(|| h.get("chat_id").and_then(Value::as_str).map(str::to_owned))
            })
        })
        .filter(|h| !h.trim().is_empty());
    match kind {
        ChannelKind::Telegram => {
            // DMs: user id == chat id.
            text::extend_unique(&mut chats, allowed_users.iter().cloned());
            text::extend_unique(&mut chats, gateway_users.iter().cloned());
            text::extend_unique(&mut chats, home);
            text::extend_unique(&mut users, env_list(env, "TELEGRAM_GROUP_ALLOWED_USERS"));
        }
        ChannelKind::Discord => {
            text::extend_unique(&mut users, allowed_users.iter().cloned());
            text::extend_unique(&mut users, gateway_users.iter().cloned());
            text::extend_unique(&mut chats, env_list(env, "DISCORD_ALLOWED_CHANNELS"));
            text::extend_unique(
                &mut chats,
                text::string_list(cfg.get("discord").and_then(|d| d.get("allowed_channels"))),
            );
            text::extend_unique(&mut chats, home);
            if !env_list(env, "DISCORD_ALLOWED_ROLES").is_empty() {
                plan.notes.push(
                    "Discord: role allowlists are not supported by Hespa; list user ids instead"
                        .to_owned(),
                );
            }
        }
        ChannelKind::Slack => {
            text::extend_unique(&mut users, allowed_users.iter().cloned());
            text::extend_unique(&mut users, gateway_users.iter().cloned());
            text::extend_unique(&mut chats, env_list(env, "SLACK_ALLOWED_CHANNELS"));
            text::extend_unique(&mut chats, home);
        }
    }
    let allow_all = env
        .get(&format!("{prefix}_ALLOW_ALL_USERS"))
        .or_else(|| env.get("GATEWAY_ALLOW_ALL_USERS"))
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    if allow_all {
        plan.notes.push(format!(
            "{}: Hermes allowed every user; Hespa only answers allowlisted chats (approve new ones with `hespa pairing`)",
            kind.label()
        ));
    }
    let names = default_token_names(kind);
    plan.channels.push(PlannedChannel {
        kind,
        bot_token: planned_token(names.0, bot_token),
        app_token: names.1.map(|n| planned_token(n, app_token)),
        allowed_chat_ids: chats,
        allowed_user_ids: users,
        default_bot: default_bot.to_owned(),
    });
}
