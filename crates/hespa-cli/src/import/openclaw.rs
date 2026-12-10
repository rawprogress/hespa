//! OpenClaw importer.
//!
//! Layout (public OpenClaw docs/source): state dir `$OPENCLAW_STATE_DIR`, else
//! `~/.openclaw-<profile>` / `~/.openclaw`; config `openclaw.json` (JSON5, `$include`,
//! `${VAR}` substitution); per-agent workspaces with `SOUL.md`, `IDENTITY.md`,
//! `AGENTS.md`, `USER.md`, `MEMORY.md`, `skills/`; cron jobs in
//! `state/openclaw.sqlite` (`cron_jobs.job_json`, read-only) or the legacy
//! `cron/jobs.json`; channels under `channels.<telegram|discord|slack>`; MCP servers
//! under `mcp.servers`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use hespa_proto::{JobDelivery, JobKind};
use serde_json::{Map, Value};

use super::common;
use super::text::{self, Note};
use super::{
    ChannelKind, ImportPlan, ImportSource, ParseOptions, PlannedBot, PlannedChannel, PlannedJob,
    PlannedToken, TokenSource, engine_for_model,
};

fn home_dir() -> Result<PathBuf> {
    if let Some(h) = std::env::var_os("OPENCLAW_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(h));
    }
    directories::BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .context("could not resolve home directory")
}

/// Resolves the OpenClaw state directory (`path` may also point at `openclaw.json`).
pub fn discover_root(path: Option<&Path>, profile: Option<&str>) -> Result<PathBuf> {
    let root = if let Some(p) = path {
        if p.is_file() {
            p.parent().map(Path::to_path_buf).unwrap_or_default()
        } else {
            p.to_path_buf()
        }
    } else if let Some(dir) = std::env::var_os("OPENCLAW_STATE_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(dir)
    } else {
        let profile = profile
            .map(str::to_owned)
            .or_else(|| std::env::var("OPENCLAW_PROFILE").ok())
            .filter(|p| !p.is_empty() && p != "default");
        let home = home_dir()?;
        match profile {
            Some(p) => home.join(format!(".openclaw-{p}")),
            None => home.join(".openclaw"),
        }
    };
    if !root.is_dir() {
        bail!(
            "no OpenClaw state directory at {} (pass the path: `hespa import openclaw <dir>`)",
            root.display()
        );
    }
    Ok(root)
}

/// Loads `openclaw.json` (JSON5) with `$include` merging. Missing config → `{}`.
fn load_config(root: &Path) -> Result<(Value, PathBuf)> {
    let path = if let Some(p) = std::env::var_os("OPENCLAW_CONFIG_PATH").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(p);
        if p.starts_with(root) {
            p
        } else {
            root.join("openclaw.json")
        }
    } else {
        root.join("openclaw.json")
    };
    if !path.is_file() {
        return Ok((Value::Object(Map::new()), path));
    }
    let value = load_json5_with_includes(&path, 0)?;
    Ok((value, path))
}

fn load_json5_with_includes(path: &Path, depth: usize) -> Result<Value> {
    if depth > 8 {
        bail!("`$include` nesting too deep at {}", path.display());
    }
    let raw =
        text::read_text(path).with_context(|| format!("failed reading {}", path.display()))?;
    let mut value: Value =
        json5::from_str(&raw).with_context(|| format!("invalid JSON5 in {}", path.display()))?;
    let base_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    resolve_includes(&mut value, &base_dir, depth)?;
    Ok(value)
}

fn resolve_includes(value: &mut Value, base_dir: &Path, depth: usize) -> Result<()> {
    let Value::Object(map) = value else {
        return Ok(());
    };
    for child in map.values_mut() {
        resolve_includes(child, base_dir, depth)?;
    }
    let Some(include) = map.remove("$include") else {
        return Ok(());
    };
    let mut merged = Value::Object(Map::new());
    for rel in text::string_list(Some(&include)) {
        let inc = load_json5_with_includes(&base_dir.join(rel), depth + 1)?;
        deep_merge(&mut merged, inc);
    }
    let own = std::mem::take(map);
    deep_merge(&mut merged, Value::Object(own));
    *value = merged;
    Ok(())
}

fn deep_merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                deep_merge(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (slot, v) => *slot = v,
    }
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for key in path {
        cur = cur.get(key)?;
    }
    cur.as_str().map(str::trim).filter(|s| !s.is_empty())
}

struct Agent {
    id: String,
    name: Option<String>,
    workspace: PathBuf,
    model: Option<String>,
    is_default: bool,
}

/// A configured path: `~` expanded; relative paths resolve against the current directory
/// like OpenClaw does, falling back to the state directory when that does not exist.
fn resolve_path(raw: &str, root: &Path, home: &Path) -> PathBuf {
    let path = text::expand_home(raw, home);
    if path.is_absolute() {
        return path;
    }
    match std::env::current_dir() {
        Ok(cwd) if cwd.join(&path).exists() => cwd.join(path),
        _ => root.join(path),
    }
}

/// Agents from `agents.entries` (map) or the legacy `agents.list` (array).
fn agents(cfg: &Value, root: &Path, vars: &HashMap<String, String>, home: &Path) -> Vec<Agent> {
    let agents_cfg = cfg.get("agents").cloned().unwrap_or(Value::Null);
    let defaults_ws = str_at(&agents_cfg, &["defaults", "workspace"])
        .map(|s| resolve_path(&text::substitute(s, vars), root, home));
    let mut raw: Vec<(String, Value)> = Vec::new();
    if let Some(entries) = agents_cfg.get("entries").and_then(Value::as_object) {
        raw.extend(entries.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    if let Some(list) = agents_cfg.get("list").and_then(Value::as_array) {
        for v in list {
            if let Some(id) = v.get("id").and_then(Value::as_str) {
                raw.push((id.to_owned(), v.clone()));
            }
        }
    }
    let env_ws = vars
        .get("OPENCLAW_WORKSPACE_DIR")
        .cloned()
        .or_else(|| std::env::var("OPENCLAW_WORKSPACE_DIR").ok())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let default_ws = defaults_ws
        .clone()
        .or(env_ws)
        .unwrap_or_else(|| root.join("workspace"));
    if raw.is_empty() {
        return vec![Agent {
            id: "main".to_owned(),
            name: None,
            workspace: default_ws,
            model: model_string(cfg.get("agents").and_then(|a| a.get("defaults"))),
            is_default: true,
        }];
    }
    let explicit_default = raw
        .iter()
        .position(|(_, v)| v.get("default").and_then(Value::as_bool) == Some(true));
    let only_one = raw.len() == 1;
    raw.into_iter()
        .enumerate()
        .map(|(idx, (id, v))| {
            let is_default = explicit_default.map_or(idx == 0 || only_one, |d| d == idx);
            let workspace = str_at(&v, &["workspace"])
                .map(|s| resolve_path(&text::substitute(s, vars), root, home))
                .unwrap_or_else(|| {
                    if is_default {
                        default_ws.clone()
                    } else if let Some(d) = &defaults_ws {
                        d.join(&id)
                    } else {
                        root.join(format!("workspace-{id}"))
                    }
                });
            Agent {
                name: str_at(&v, &["identity", "name"])
                    .or_else(|| str_at(&v, &["name"]))
                    .map(str::to_owned),
                model: model_string(Some(&v)),
                workspace,
                is_default,
                id,
            }
        })
        .collect()
}

fn model_string(v: Option<&Value>) -> Option<String> {
    let m = v?.get("model")?;
    match m {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("primary").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

/// `IDENTITY.md` fields (`- **Name:** Molty`), placeholders ignored.
fn identity_fields(md: &str) -> Vec<(String, String)> {
    text::markdown_notes(md)
        .into_iter()
        .filter_map(|n| match n {
            Note::Field { label, value } => Some((label.to_ascii_lowercase(), value)),
            Note::Text(_) => None,
        })
        .collect()
}

/// Persona: identity line + SOUL.md + AGENTS.md operating rules.
fn persona_for(ws: &Path, identity: &[(String, String)]) -> String {
    let mut parts = Vec::new();
    let field = |k: &str| {
        identity
            .iter()
            .find(|(l, _)| l == k)
            .map(|(_, v)| v.clone())
    };
    if let Some(name) = field("name") {
        let mut line = format!("You are {name}");
        if let Some(creature) = field("creature") {
            line.push_str(&format!(", {creature}"));
        }
        line.push('.');
        if let Some(vibe) = field("vibe") {
            line.push_str(&format!(" Vibe: {vibe}."));
        }
        if let Some(emoji) = field("emoji") {
            line.push_str(&format!(" Signature emoji: {emoji}."));
        }
        parts.push(line);
    }
    if let Some(soul) = text::read_text(&ws.join("SOUL.md")) {
        let soul = text::strip_html_comments(&soul).trim().to_owned();
        if !soul.is_empty() {
            parts.push(soul);
        }
    }
    if let Some(agents) = text::read_text(&ws.join("AGENTS.md")) {
        let rules = text::strip_html_comments(&agents).trim().to_owned();
        if !rules.is_empty() {
            parts.push(format!(
                "## Operating rules (imported from OpenClaw AGENTS.md)\n\n{rules}"
            ));
        }
    }
    parts.join("\n\n")
}

const ORIGINAL_FILES: &[&str] = &[
    "SOUL.md",
    "IDENTITY.md",
    "AGENTS.md",
    "USER.md",
    "MEMORY.md",
    "TOOLS.md",
    "HEARTBEAT.md",
    "BOOT.md",
];

/// Builds the import plan for the OpenClaw state dir `root`.
pub fn build_plan(root: &Path, opts: &ParseOptions) -> Result<ImportPlan> {
    let mut plan = ImportPlan::new(ImportSource::Openclaw, root.to_path_buf());
    let home = home_dir()?;
    let (cfg, cfg_path) = load_config(root)?;
    if !cfg_path.is_file() {
        plan.notes.push(format!(
            "no {} found; importing workspace files only",
            cfg_path.display()
        ));
    }
    let mut vars = text::parse_env_file(&text::read_text(&root.join(".env")).unwrap_or_default());
    if let Some(inline) = cfg
        .get("env")
        .and_then(|e| e.get("vars"))
        .and_then(Value::as_object)
    {
        for (k, v) in inline {
            if let Some(s) = v.as_str() {
                vars.insert(k.clone(), s.to_owned());
            }
        }
    }

    let agents = agents(&cfg, root, &vars, &home);
    let single = agents.len() == 1;
    let mut agent_bots: Vec<(String, String)> = Vec::new(); // (agent id, bot name)
    for agent in &agents {
        let ws = &agent.workspace;
        let identity = text::read_text(&ws.join("IDENTITY.md"))
            .map(|md| identity_fields(&md))
            .unwrap_or_default();
        let identity_name = identity
            .iter()
            .find(|(l, _)| l == "name")
            .map(|(_, v)| v.clone());
        let bot_name = match (&opts.bot_name, single) {
            (Some(n), true) => text::slug(n, "openclaw"),
            _ if agent.is_default && agent.id == "main" => text::slug(
                identity_name
                    .as_deref()
                    .or(agent.name.as_deref())
                    .unwrap_or("openclaw"),
                "openclaw",
            ),
            _ => text::slug(&agent.id, "openclaw"),
        };
        if !ws.is_dir() {
            plan.skip(
                format!("workspace of agent `{}`", agent.id),
                format!("{} does not exist", ws.display()),
            );
        }
        let files: Vec<(String, String)> = ORIGINAL_FILES
            .iter()
            .filter_map(|f| text::read_text(&ws.join(f)).map(|c| ((*f).to_owned(), c)))
            .collect();
        for retired in ["TOOLS.md", "HEARTBEAT.md", "BOOT.md", "BOOTSTRAP.md"] {
            if ws.join(retired).is_file() {
                plan.skip(
                    format!("{retired} ({})", agent.id),
                    if retired == "HEARTBEAT.md" {
                        "use a Hespa heartbeat routine (`hespa job create --kind heartbeat`) instead; original kept under imported/"
                    } else {
                        "OpenClaw-specific bootstrap/tool notes; original kept under imported/"
                    },
                );
            }
        }
        let engine = opts
            .engine
            .unwrap_or_else(|| engine_for_model(agent.model.as_deref(), None));
        plan.bots.push(PlannedBot {
            name: bot_name.clone(),
            engine,
            persona: persona_for(ws, &identity),
            source_model: agent.model.clone(),
            files,
        });

        // USER.md → global user facts; MEMORY.md → bot facts.
        if let Some(user) = text::read_text(&ws.join("USER.md")) {
            common::add_note_facts(&mut plan, None, "user", text::markdown_notes(&user));
        }
        if let Some(memory) = text::read_text(&ws.join("MEMORY.md")) {
            common::add_note_facts(
                &mut plan,
                Some(&bot_name),
                &bot_name,
                text::markdown_notes(&memory),
            );
        }
        let daily = std::fs::read_dir(ws.join("memory"))
            .map(|it| {
                it.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                    .count()
            })
            .unwrap_or(0);
        if daily > 0 {
            plan.skip(
                format!(
                    "{daily} daily memory log(s) in {}",
                    ws.join("memory").display()
                ),
                "raw day logs; Hespa builds memory from sessions (curated MEMORY.md was imported)",
            );
        }
        if ws.join("DREAMS.md").is_file() {
            plan.skip("DREAMS.md", "OpenClaw dreaming output; not a Hespa concept");
        }

        // Workspace skills → assigned to this bot.
        let assign = vec![bot_name.clone()];
        for dir in [ws.join("skills"), ws.join(".agents").join("skills")] {
            common::add_skills(
                &mut plan,
                &dir,
                &assign,
                &format!("{} workspace", agent.id),
                &HashSet::new(),
                "",
            );
        }
        let workshop = root
            .join("agents")
            .join(&agent.id)
            .join("agent")
            .join("workshop-skills");
        common::add_skills(
            &mut plan,
            &workshop,
            &assign,
            &format!("{} workshop", agent.id),
            &HashSet::new(),
            "",
        );
        agent_bots.push((agent.id.clone(), bot_name));
    }
    let all_bots = plan.bot_names();
    common::add_skills(
        &mut plan,
        &root.join("skills"),
        &all_bots,
        "shared skills",
        &HashSet::new(),
        "",
    );
    if home.join(".agents").join("skills").is_dir() {
        plan.notes.push(
            "~/.agents/skills is shared with other tools and was not imported; add skills from it with `hespa library add --kind skill --name <n> --file <dir>/SKILL.md`".to_owned(),
        );
    }

    // MCP servers → library, assigned to every imported bot.
    if let Some(servers) = cfg
        .get("mcp")
        .and_then(|m| m.get("servers"))
        .and_then(Value::as_object)
    {
        for (name, def) in servers {
            common::add_mcp_server(
                &mut plan,
                name,
                def,
                &all_bots,
                opts.include_secrets,
                "openclaw.json mcp.servers",
            );
        }
    }

    // Cron jobs.
    let default_bot = agent_bots
        .iter()
        .find(|(id, _)| agents.iter().any(|a| &a.id == id && a.is_default))
        .or_else(|| agent_bots.first())
        .map(|(_, b)| b.clone())
        .unwrap_or_else(|| "openclaw".to_owned());
    let jobs = load_cron_jobs(root, &mut plan);
    for job in jobs {
        map_cron_job(&mut plan, &job, &agent_bots, &default_bot);
    }

    // Channels.
    if let Some(channels) = cfg.get("channels").and_then(Value::as_object) {
        for (key, kind) in [
            ("telegram", ChannelKind::Telegram),
            ("discord", ChannelKind::Discord),
            ("slack", ChannelKind::Slack),
        ] {
            if let Some(ch) = channels.get(key) {
                map_channel(&mut plan, kind, ch, &default_bot, &vars, root, opts);
            }
        }
        for other in channels.keys() {
            if !matches!(
                other.as_str(),
                "telegram" | "discord" | "slack" | "defaults"
            ) {
                plan.skip(
                    format!("channel `{other}`"),
                    "Hespa bridges Telegram, Discord and Slack only",
                );
            }
        }
    }
    Ok(plan)
}

/// Cron jobs from `state/openclaw.sqlite` (read-only) and the legacy `cron/jobs.json`,
/// deduplicated by id.
fn load_cron_jobs(root: &Path, plan: &mut ImportPlan) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |job: Value, out: &mut Vec<Value>| {
        let id = job
            .get("id")
            .or_else(|| job.get("jobId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| job.to_string());
        if seen.insert(id) {
            out.push(job);
        }
    };
    let db = root.join("state").join("openclaw.sqlite");
    if db.is_file() {
        match read_sqlite_jobs(&db) {
            Ok(jobs) => {
                for j in jobs {
                    push(j, &mut out);
                }
            }
            Err(err) => plan.skip(
                format!("cron jobs in {}", db.display()),
                format!("could not read the database read-only: {err}"),
            ),
        }
    }
    let legacy = root.join("cron").join("jobs.json");
    if let Some(raw) = text::read_text(&legacy) {
        match serde_json::from_str::<Value>(&raw) {
            Ok(v) => {
                let list = v
                    .get("jobs")
                    .and_then(Value::as_array)
                    .cloned()
                    .or_else(|| v.as_array().cloned())
                    .unwrap_or_default();
                for j in list {
                    push(j, &mut out);
                }
            }
            Err(err) => plan.skip(legacy.display().to_string(), format!("invalid JSON: {err}")),
        }
    }
    out
}

fn read_sqlite_jobs(db: &Path) -> Result<Vec<Value>> {
    let conn = rusqlite::Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut stmt = conn.prepare("SELECT job_json FROM cron_jobs ORDER BY rowid")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for raw in rows {
        if let Ok(v) = serde_json::from_str::<Value>(&raw?) {
            out.push(v);
        }
    }
    Ok(out)
}

fn map_cron_job(
    plan: &mut ImportPlan,
    job: &Value,
    agent_bots: &[(String, String)],
    default_bot: &str,
) {
    let label = job
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| job.get("id").and_then(Value::as_str))
        .unwrap_or("cron job")
        .to_owned();
    let what = format!("cron job `{label}`");
    let bot = job
        .get("agentId")
        .and_then(Value::as_str)
        .and_then(|id| agent_bots.iter().find(|(a, _)| a == id))
        .map_or_else(|| default_bot.to_owned(), |(_, b)| b.clone());
    let payload = job.get("payload").cloned().unwrap_or(Value::Null);
    let prompt = match payload.get("kind").and_then(Value::as_str) {
        Some("agentTurn") => payload
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned),
        Some("systemEvent") => payload
            .get("text")
            .and_then(Value::as_str)
            .map(|t| format!("Scheduled reminder: {t}")),
        Some(other) => {
            plan.skip(
                what,
                format!("payload `{other}` runs a command/script, which Hespa routines do not do (use a pre-check or a skill)"),
            );
            return;
        }
        None => None,
    };
    let Some(prompt) = prompt.filter(|p| !p.trim().is_empty()) else {
        plan.skip(what, "no prompt in the payload");
        return;
    };
    let schedule = job.get("schedule").cloned().unwrap_or(Value::Null);
    let (kind, spec, use_local_tz) = match schedule.get("kind").and_then(Value::as_str) {
        Some("cron") => {
            let Some(expr) = schedule.get("expr").and_then(Value::as_str) else {
                plan.skip(what, "cron schedule without `expr`");
                return;
            };
            let tz = schedule.get("tz").and_then(Value::as_str).unwrap_or("");
            let utc = common::is_utc(tz);
            if !tz.is_empty() && !utc {
                plan.notes.push(format!(
                    "{what}: time zone `{tz}` is not carried over; Hespa runs it in the daemon host's local time"
                ));
            }
            (JobKind::Cron, expr.trim().to_owned(), !utc)
        }
        Some("every") => {
            let ms = schedule.get("everyMs").and_then(Value::as_u64).unwrap_or(0);
            if ms == 0 {
                plan.skip(what, "interval schedule without `everyMs`");
                return;
            }
            (JobKind::Every, (ms / 1000).max(1).to_string(), true)
        }
        Some("at") => {
            let at = schedule.get("at").and_then(Value::as_str).unwrap_or("");
            match DateTime::parse_from_rfc3339(at) {
                Ok(t) if t.with_timezone(&Utc) > Utc::now() => {
                    (JobKind::At, t.with_timezone(&Utc).to_rfc3339(), true)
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
        Some(other) => {
            plan.skip(
                what,
                format!("`{other}` schedules have no Hespa equivalent"),
            );
            return;
        }
        None => {
            plan.skip(what, "no schedule");
            return;
        }
    };
    let delivery = match job
        .get("delivery")
        .and_then(|d| d.get("mode"))
        .and_then(Value::as_str)
    {
        Some("none") => JobDelivery::Silent,
        Some("announce") => JobDelivery::ChannelPush,
        Some("webhook") => {
            plan.notes.push(format!(
                "{what}: webhook delivery becomes Inbox delivery; add an outbound hook (`hespa hook`) if you still need the POST"
            ));
            JobDelivery::InboxAlways
        }
        _ => JobDelivery::InboxOnOutput,
    };
    plan.jobs.push(PlannedJob {
        bot,
        name: text::slug(&label, "openclaw-job"),
        kind,
        spec,
        prompt,
        enabled: job.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        delivery,
        use_local_tz,
    });
}

/// Resolves a channel secret value (`"${VAR}"`, SecretRef object, literal, token file).
fn token_source(
    value: Option<&Value>,
    token_file: Option<&str>,
    env_fallback: &str,
    vars: &HashMap<String, String>,
    root: &Path,
    include_secrets: bool,
) -> Option<TokenSource> {
    match value {
        Some(Value::String(s)) if !s.trim().is_empty() => {
            if let Some(var) = text::env_ref(s) {
                return Some(TokenSource::Env { var });
            }
            Some(TokenSource::Literal {
                value: include_secrets.then(|| text::substitute(s.trim(), vars)),
            })
        }
        Some(Value::Object(r)) => {
            let source = r.get("source").and_then(Value::as_str).unwrap_or("");
            let id = r.get("id").and_then(Value::as_str).unwrap_or("");
            match source {
                "env" if !id.is_empty() => Some(TokenSource::Env { var: id.to_owned() }),
                "file" if !id.is_empty() => {
                    let path = root.join(id);
                    Some(TokenSource::Literal {
                        value: include_secrets
                            .then(|| text::read_text(&path).map(|v| v.trim().to_owned()))
                            .flatten(),
                    })
                }
                other => Some(TokenSource::Manual {
                    hint: format!("the source reads it via a `{other}` secret reference"),
                }),
            }
        }
        _ => {
            if let Some(file) = token_file {
                let path = text::expand_home(file, root);
                let path = if path.is_absolute() {
                    path
                } else {
                    root.join(path)
                };
                return Some(TokenSource::Literal {
                    value: include_secrets
                        .then(|| text::read_text(&path).map(|v| v.trim().to_owned()))
                        .flatten(),
                });
            }
            (!env_fallback.is_empty()).then(|| TokenSource::Env {
                var: env_fallback.to_owned(),
            })
        }
    }
}

fn map_channel(
    plan: &mut ImportPlan,
    kind: ChannelKind,
    raw: &Value,
    default_bot: &str,
    vars: &HashMap<String, String>,
    root: &Path,
    opts: &ParseOptions,
) {
    // Multi-account: merge the default (or first) account over the base section.
    let mut ch = raw.clone();
    if let Some(accounts) = raw.get("accounts").and_then(Value::as_object) {
        let pick = raw
            .get("defaultAccount")
            .and_then(Value::as_str)
            .and_then(|d| accounts.get(d))
            .or_else(|| accounts.values().next())
            .cloned();
        if let Some(acc) = pick {
            deep_merge(&mut ch, acc);
        }
        if accounts.len() > 1 {
            plan.notes.push(format!(
                "{}: {} accounts configured; only the default account was imported",
                kind.label(),
                accounts.len()
            ));
        }
    }
    if ch.get("enabled").and_then(Value::as_bool) == Some(false) {
        plan.skip(
            format!("{} channel", kind.label()),
            "disabled in the source",
        );
        return;
    }
    let mut chats: Vec<String> = Vec::new();
    let mut users: Vec<String> = Vec::new();
    let allow_from = text::string_list(ch.get("allowFrom"));
    let group_allow = text::string_list(ch.get("groupAllowFrom"));
    let include = opts.include_secrets;
    let (bot_token, app_token) = match kind {
        ChannelKind::Telegram => {
            // Private chats share the user's id: allowFrom users become allowed chats.
            text::extend_unique(&mut chats, allow_from.iter().map(|s| strip_prefix_id(s)));
            if let Some(groups) = ch.get("groups").and_then(Value::as_object) {
                text::extend_unique(
                    &mut chats,
                    groups
                        .keys()
                        .filter(|k| *k != "*")
                        .map(|k| strip_prefix_id(k)),
                );
            }
            text::extend_unique(&mut users, group_allow.iter().map(|s| strip_prefix_id(s)));
            let tok = token_source(
                ch.get("botToken"),
                ch.get("tokenFile").and_then(Value::as_str),
                "TELEGRAM_BOT_TOKEN",
                vars,
                root,
                include,
            );
            (tok, None)
        }
        ChannelKind::Discord => {
            text::extend_unique(&mut users, allow_from.iter().map(|s| strip_prefix_id(s)));
            if let Some(guilds) = ch.get("guilds").and_then(Value::as_object) {
                for g in guilds.values() {
                    text::extend_unique(&mut users, text::string_list(g.get("users")));
                    if let Some(chs) = g.get("channels").and_then(Value::as_object) {
                        text::extend_unique(&mut chats, chs.keys().filter(|k| *k != "*").cloned());
                    }
                }
            }
            if !allow_from.is_empty() {
                plan.notes.push(
                    "Discord: Hespa authorizes DMs by channel id; approve DM channels with `hespa pairing` after the bridge starts".to_owned(),
                );
            }
            let tok = token_source(
                ch.get("token"),
                None,
                "DISCORD_BOT_TOKEN",
                vars,
                root,
                include,
            );
            (tok, None)
        }
        ChannelKind::Slack => {
            text::extend_unique(&mut users, allow_from.iter().map(|s| strip_prefix_id(s)));
            if let Some(chs) = ch.get("channels").and_then(Value::as_object) {
                for (id, c) in chs {
                    if id != "*" {
                        text::extend_unique(&mut chats, [id.clone()]);
                    }
                    text::extend_unique(&mut users, text::string_list(c.get("users")));
                }
            }
            if ch.get("mode").and_then(Value::as_str) == Some("http") {
                plan.notes.push(
                    "Slack: the source used HTTP mode; Hespa uses Socket Mode and needs an app-level token (xapp-…)".to_owned(),
                );
            }
            let bot = token_source(
                ch.get("botToken"),
                None,
                "SLACK_BOT_TOKEN",
                vars,
                root,
                include,
            );
            let app = token_source(
                ch.get("appToken"),
                None,
                "SLACK_APP_TOKEN",
                vars,
                root,
                include,
            );
            (bot, app)
        }
    };
    chats.retain(|c| !c.is_empty() && c != "*");
    users.retain(|u| !u.is_empty() && u != "*");
    if ch.get("dmPolicy").and_then(Value::as_str) == Some("open") {
        plan.notes.push(format!(
            "{}: the source allowed DMs from anyone; Hespa only answers allowlisted chats (approve new ones with `hespa pairing`)",
            kind.label()
        ));
    }
    let names = default_token_names(kind);
    let bot_token = planned_token(names.0, bot_token);
    let app_token = names.1.map(|n| planned_token(n, app_token));
    plan.channels.push(PlannedChannel {
        kind,
        bot_token,
        app_token,
        allowed_chat_ids: chats,
        allowed_user_ids: users,
        default_bot: default_bot.to_owned(),
    });
}

/// Strips channel prefixes such as `tg:` / `telegram:` / `discord:` / `user:`.
fn strip_prefix_id(raw: &str) -> String {
    let t = raw.trim();
    match t.rsplit_once(':') {
        Some((prefix, id)) if !prefix.is_empty() && !prefix.contains('/') => id.trim().to_owned(),
        _ => t.to_owned(),
    }
}

/// Hespa's conventional env var names for channel tokens.
pub fn default_token_names(kind: ChannelKind) -> (&'static str, Option<&'static str>) {
    match kind {
        ChannelKind::Telegram => ("HESPA_TELEGRAM_TOKEN", None),
        ChannelKind::Discord => ("HESPA_DISCORD_TOKEN", None),
        ChannelKind::Slack => ("HESPA_SLACK_BOT_TOKEN", Some("HESPA_SLACK_APP_TOKEN")),
    }
}

/// A token under its Hespa name; env references keep the source's variable name.
pub fn planned_token(default_name: &str, source: Option<TokenSource>) -> PlannedToken {
    match source {
        Some(TokenSource::Env { var }) => PlannedToken {
            env_name: var.clone(),
            source: TokenSource::Env { var },
        },
        Some(other) => PlannedToken {
            env_name: default_name.to_owned(),
            source: other,
        },
        None => PlannedToken {
            env_name: default_name.to_owned(),
            source: TokenSource::Manual {
                hint: "no token found in the source config".to_owned(),
            },
        },
    }
}
