//! Importer tests: fixtures built from the documented OpenClaw / Hermes on-disk formats
//! (no personal data), one test per mapping, and an idempotent `--apply` against a
//! stateful in-process mock daemon.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use hespa_proto::{
    Bot, ClientFrame, EngineKind, Job, JobDelivery, JobKind, LibraryItem, LibraryItemKind,
    MemoryFact, MemoryStats, PROTOCOL_VERSION, ServerFrame, Session, SessionKind, SessionStatus,
};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use super::*;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn opts(include_secrets: bool) -> ParseOptions {
    ParseOptions {
        include_secrets,
        ..ParseOptions::default()
    }
}

// ── OpenClaw fixture ─────────────────────────────────────────────────────────

const OPENCLAW_JSON5: &str = r#"{
  // JSON5: comments, unquoted keys, trailing commas
  $include: "./channels.json5",
  env: { vars: { WS_ROOT: "WSROOT" } },
  agents: {
    defaults: { workspace: "${WS_ROOT}/main-ws" },
    entries: {
      main: { default: true, model: { primary: "anthropic/claude-sonnet" } },
      research: { name: "Researcher", model: "openai/gpt-5", workspace: "RESEARCH_WS", },
    },
  },
  mcp: {
    servers: {
      linear: { command: "npx", args: ["-y", "linear-mcp"], env: { LINEAR_API_KEY: "lin_fake_123", REGION: "${REGION}" } },
      docs: { url: "https://mcp.example.invalid/mcp", transport: "streamable-http", headers: { Authorization: "Bearer fake-header-token" } },
      off: { enabled: false, command: "x" },
    },
  },
}"#;

const CHANNELS_JSON5: &str = r#"{
  channels: {
    telegram: {
      enabled: true,
      botToken: "123456:FAKE-telegram-token",
      dmPolicy: "allowlist",
      allowFrom: ["111111111", "tg:222222222", "@someone"],
      groupAllowFrom: ["333333333"],
      groups: { "-1001234567890": { requireMention: true }, "*": {} },
    },
    discord: {
      token: { source: "env", provider: "default", id: "MY_DISCORD_TOKEN" },
      allowFrom: ["444444444444444444"],
      guilds: { "555": { users: ["666666666666666666"], channels: { "777777777777777777": {} } } },
    },
    slack: {
      mode: "socket",
      botToken: "${SLACK_BOT_TOKEN}",
      appToken: { source: "exec", provider: "vault", id: "slack/app" },
      allowFrom: ["U0FAKE1"],
      channels: { C0FAKE1: { users: ["U0FAKE2"] } },
    },
    whatsapp: { enabled: true },
  },
}"#;

fn openclaw_fixture(root: &Path) {
    let main_ws = root.join("WSROOT").join("main-ws");
    let research_ws = root.join("RESEARCH_WS");
    let cfg = OPENCLAW_JSON5
        .replace("${WS_ROOT}", &format!("{}/${{WS_ROOT}}", root.display()))
        .replace("RESEARCH_WS", &research_ws.display().to_string());
    write(root, "openclaw.json", &cfg);
    write(root, "channels.json5", CHANNELS_JSON5);
    write(
        &main_ws,
        "SOUL.md",
        "<!-- persona -->\nYou are calm, precise and a little dry.\n",
    );
    write(
        &main_ws,
        "IDENTITY.md",
        "# IDENTITY.md\n\n- **Name:** Molty\n- **Creature:** a friendly lobster\n- **Vibe:** calm\n- **Emoji:** (pick something you like)\n",
    );
    write(
        &main_ws,
        "AGENTS.md",
        "# Rules\n\n- Never push to main.\n\n## Tools\n- git\n",
    );
    write(
        &main_ws,
        "USER.md",
        "# USER.md\n\n- **Name:** Sam\n- **Timezone:** Europe/Berlin\n- **Pronouns:** (fill in)\n- Prefers short answers\n",
    );
    write(
        &main_ws,
        "MEMORY.md",
        "# Memory\n\n- The home server is called `atlas`.\n- Backups run nightly.\n",
    );
    write(&main_ws, "HEARTBEAT.md", "check inbox\n");
    write(&main_ws, "memory/2026-11-01.md", "day log\n");
    write(
        &main_ws,
        "skills/weather/SKILL.md",
        "---\nname: weather\ndescription: Forecast for a city\n---\n# Weather\nUse wttr.in.\n",
    );
    write(&main_ws, "skills/weather/scripts/fetch.sh", "#!/bin/sh\n");
    write(
        &research_ws,
        "SOUL.md",
        "You dig through papers and summarize them.\n",
    );
    write(
        root,
        "skills/shared-notes/SKILL.md",
        "---\nname: shared-notes\ndescription: Shared note conventions\n---\nBody\n",
    );

    // Cron: SQLite store (current) + legacy jobs.json (one duplicate id, one extra).
    let future = (Utc::now() + chrono::Duration::days(30)).to_rfc3339();
    let jobs = [
        serde_json::json!({"id":"j1","name":"Morning summary","enabled":true,"agentId":"main",
            "schedule":{"kind":"cron","expr":"0 8 * * *","tz":"Europe/Berlin"},
            "payload":{"kind":"agentTurn","message":"Summarize my day"},
            "delivery":{"mode":"announce","channel":"telegram"}}),
        serde_json::json!({"id":"j2","name":"Poll feeds","enabled":false,"agentId":"research",
            "schedule":{"kind":"every","everyMs":900000},
            "payload":{"kind":"agentTurn","message":"Check feeds"},
            "delivery":{"mode":"none"}}),
        serde_json::json!({"id":"j3","name":"Run script","schedule":{"kind":"cron","expr":"* * * * *"},
            "payload":{"kind":"command","argv":["ls"]}}),
        serde_json::json!({"id":"j4","name":"Old reminder","schedule":{"kind":"at","at":"2020-01-01T00:00:00Z"},
            "payload":{"kind":"systemEvent","text":"stretch"}}),
        serde_json::json!({"id":"j5","name":"Future reminder","schedule":{"kind":"at","at":future},
            "payload":{"kind":"systemEvent","text":"renew passport"}}),
    ];
    fs::create_dir_all(root.join("state")).unwrap();
    let conn = rusqlite::Connection::open(root.join("state").join("openclaw.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE cron_jobs (job_id TEXT PRIMARY KEY, agent_id TEXT, job_json TEXT NOT NULL);",
    )
    .unwrap();
    for j in &jobs[..4] {
        conn.execute(
            "INSERT INTO cron_jobs (job_id, agent_id, job_json) VALUES (?1, NULL, ?2)",
            rusqlite::params![j["id"].as_str().unwrap(), j.to_string()],
        )
        .unwrap();
    }
    drop(conn);
    let legacy = serde_json::json!({"version":1,"jobs":[jobs[0].clone(), jobs[4].clone()]});
    write(root, "cron/jobs.json", &legacy.to_string());
}

#[test]
fn openclaw_agents_become_bots_with_persona_from_identity_soul_and_agents_md() {
    let tmp = tempfile::tempdir().unwrap();
    openclaw_fixture(tmp.path());
    let plan = openclaw::build_plan(tmp.path(), &opts(false)).unwrap();
    let names = plan.bot_names();
    assert_eq!(names, vec!["molty".to_owned(), "research".to_owned()]);
    let molty = &plan.bots[0];
    assert_eq!(molty.engine, EngineKind::ClaudeCode);
    assert!(
        molty
            .persona
            .starts_with("You are Molty, a friendly lobster. Vibe: calm.")
    );
    assert!(!molty.persona.contains("pick something"));
    assert!(
        molty
            .persona
            .contains("You are calm, precise and a little dry.")
    );
    assert!(!molty.persona.contains("<!--"));
    assert!(
        molty
            .persona
            .contains("Operating rules (imported from OpenClaw AGENTS.md)")
    );
    assert!(molty.persona.contains("Never push to main."));
    let files: Vec<&str> = molty.files.iter().map(|(n, _)| n.as_str()).collect();
    for f in [
        "SOUL.md",
        "IDENTITY.md",
        "AGENTS.md",
        "USER.md",
        "MEMORY.md",
        "HEARTBEAT.md",
    ] {
        assert!(files.contains(&f), "{f} kept as original");
    }
    // Model → engine; --engine override; --bot only renames a single agent.
    assert_eq!(plan.bots[1].engine, EngineKind::Codex);
    let forced = openclaw::build_plan(
        tmp.path(),
        &ParseOptions {
            engine: Some(EngineKind::Gemini),
            bot_name: Some("ignored-for-two".to_owned()),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(forced.bots.iter().all(|b| b.engine == EngineKind::Gemini));
    assert_eq!(forced.bot_names(), names);
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.what.starts_with("HEARTBEAT.md"))
    );
}

#[test]
fn openclaw_user_and_memory_notes_become_facts_and_daily_logs_are_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    openclaw_fixture(tmp.path());
    let plan = openclaw::build_plan(tmp.path(), &opts(false)).unwrap();
    let fact = |bot: Option<&str>, s: &str, p: &str, o: &str| PlannedFact {
        bot: bot.map(str::to_owned),
        subject: s.to_owned(),
        predicate: p.to_owned(),
        object: o.to_owned(),
    };
    assert!(plan.facts.contains(&fact(None, "user", "name", "Sam")));
    assert!(
        plan.facts
            .contains(&fact(None, "user", "timezone", "Europe/Berlin"))
    );
    assert!(
        plan.facts
            .contains(&fact(None, "user", "note", "Prefers short answers"))
    );
    assert!(!plan.facts.iter().any(|f| f.predicate == "pronouns"));
    assert!(plan.facts.contains(&fact(
        Some("molty"),
        "molty",
        "note",
        "The home server is called `atlas`."
    )));
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.what.contains("daily memory log"))
    );
}

#[test]
fn openclaw_skills_and_mcp_servers_map_to_library_items_without_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    openclaw_fixture(tmp.path());
    let plan = openclaw::build_plan(tmp.path(), &opts(false)).unwrap();
    let item = |n: &str| plan.library.iter().find(|i| i.name == n).unwrap();
    let weather = item("weather");
    assert_eq!(weather.kind, LibraryItemKind::Skill);
    assert_eq!(weather.description, "Forecast for a city");
    assert_eq!(weather.assign_to, vec!["molty".to_owned()]);
    assert!(
        plan.notes
            .iter()
            .any(|n| n.contains("skill `weather` has 1 supporting file"))
    );
    assert_eq!(
        item("shared-notes").assign_to,
        vec!["molty".to_owned(), "research".to_owned()]
    );

    let linear: serde_json::Value = serde_json::from_str(&item("linear").content).unwrap();
    assert_eq!(linear["command"], "npx");
    assert_eq!(linear["env"]["LINEAR_API_KEY"], "${LINEAR_API_KEY}");
    assert_eq!(linear["env"]["REGION"], "${REGION}");
    let docs: serde_json::Value = serde_json::from_str(&item("docs").content).unwrap();
    assert_eq!(docs["type"], "http");
    assert_eq!(
        docs["headers"]["Authorization"],
        "Bearer ${MCP_HEADER_AUTHORIZATION}"
    );
    assert!(!plan.library.iter().any(|i| i.name == "off"));
    assert!(plan.notes.iter().any(|n| n.contains("LINEAR_API_KEY")));
    for i in &plan.library {
        assert!(!i.content.contains("lin_fake_123"));
        assert!(!i.content.contains("fake-header-token"));
    }

    let with_secrets = openclaw::build_plan(tmp.path(), &opts(true)).unwrap();
    let linear = with_secrets
        .library
        .iter()
        .find(|i| i.name == "linear")
        .unwrap();
    assert!(linear.content.contains("lin_fake_123"));
}

#[test]
fn openclaw_cron_jobs_map_schedules_payloads_and_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    openclaw_fixture(tmp.path());
    let plan = openclaw::build_plan(tmp.path(), &opts(false)).unwrap();
    let names: Vec<&str> = plan.jobs.iter().map(|j| j.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["morning-summary", "poll-feeds", "future-reminder"]
    );
    let morning = &plan.jobs[0];
    assert_eq!(morning.bot, "molty");
    assert_eq!(morning.kind, JobKind::Cron);
    assert_eq!(morning.spec, "0 8 * * *");
    assert_eq!(morning.delivery, JobDelivery::ChannelPush);
    assert!(morning.use_local_tz);
    assert_eq!(morning.timezone.as_deref(), Some("Europe/Berlin"));
    let poll = &plan.jobs[1];
    assert_eq!(poll.bot, "research");
    assert_eq!((poll.kind, poll.spec.as_str()), (JobKind::Every, "900"));
    assert!(!poll.enabled);
    assert_eq!(poll.delivery, JobDelivery::Silent);
    let future = &plan.jobs[2];
    assert_eq!(future.kind, JobKind::At);
    assert!(future.prompt.contains("renew passport"));
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.what == "cron job `Run script`")
    );
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.what == "cron job `Old reminder`" && s.reason.contains("past"))
    );
}

#[test]
fn openclaw_channels_map_allowlists_and_token_sources() {
    let tmp = tempfile::tempdir().unwrap();
    openclaw_fixture(tmp.path());
    let plan = openclaw::build_plan(tmp.path(), &opts(false)).unwrap();
    let ch = |k: ChannelKind| plan.channels.iter().find(|c| c.kind == k).unwrap();

    let tg = ch(ChannelKind::Telegram);
    assert_eq!(
        tg.allowed_chat_ids,
        vec!["111111111", "222222222", "@someone", "-1001234567890"]
    );
    assert_eq!(tg.allowed_user_ids, vec!["333333333"]);
    assert_eq!(tg.default_bot, "molty");
    assert_eq!(tg.bot_token.env_name, "HESPA_TELEGRAM_TOKEN");
    assert_eq!(tg.bot_token.source, TokenSource::Literal { value: None });

    let dc = ch(ChannelKind::Discord);
    assert_eq!(dc.allowed_chat_ids, vec!["777777777777777777"]);
    assert_eq!(
        dc.allowed_user_ids,
        vec!["444444444444444444", "666666666666666666"]
    );
    assert_eq!(dc.bot_token.env_name, "MY_DISCORD_TOKEN");

    let sl = ch(ChannelKind::Slack);
    assert_eq!(sl.bot_token.env_name, "SLACK_BOT_TOKEN");
    assert_eq!(sl.allowed_chat_ids, vec!["C0FAKE1"]);
    assert_eq!(sl.allowed_user_ids, vec!["U0FAKE1", "U0FAKE2"]);
    let app = sl.app_token.as_ref().unwrap();
    assert_eq!(app.env_name, "HESPA_SLACK_APP_TOKEN");
    assert!(matches!(app.source, TokenSource::Manual { .. }));
    assert!(plan.skipped.iter().any(|s| s.what == "channel `whatsapp`"));

    let with_secrets = openclaw::build_plan(tmp.path(), &opts(true)).unwrap();
    let tg = with_secrets
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Telegram)
        .unwrap();
    assert_eq!(
        tg.bot_token.source,
        TokenSource::Literal {
            value: Some("123456:FAKE-telegram-token".to_owned())
        }
    );
    // Secrets never appear in the JSON plan.
    let json = serde_json::to_string(&with_secrets).unwrap();
    assert!(!json.contains("FAKE-telegram-token"));
}

#[test]
fn openclaw_without_config_imports_the_default_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "workspace/SOUL.md", "Be kind.\n");
    let plan = openclaw::build_plan(tmp.path(), &opts(false)).unwrap();
    assert_eq!(plan.bot_names(), vec!["openclaw".to_owned()]);
    assert_eq!(plan.bots[0].persona, "Be kind.");
    assert!(
        plan.notes
            .iter()
            .any(|n| n.contains("workspace files only"))
    );
    let renamed = openclaw::build_plan(
        tmp.path(),
        &ParseOptions {
            bot_name: Some("Claw Bot".to_owned()),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert_eq!(renamed.bot_names(), vec!["claw-bot".to_owned()]);
}

// ── Hermes fixture ───────────────────────────────────────────────────────────

const HERMES_CONFIG: &str = r#"
model:
  provider: openai
  default: gpt-5
display:
  personality: mentor
personalities:
  mentor:
    description: A patient mentor.
    tone: warm
agent:
  system_prompt: Always answer in English.
mcp_servers:
  github:
    command: npx
    args: ["-y", "@modelcontextprotocol/server-github"]
    env:
      GITHUB_PERSONAL_ACCESS_TOKEN: ghp_fake_token
  remote:
    url: https://mcp.example.invalid/sse
    transport: sse
discord:
  allowed_channels: ["888888888888888888"]
"#;

const HERMES_ENV: &str = "\
# Hermes secrets (fake)
TELEGRAM_BOT_TOKEN=999999:FAKE-hermes-telegram
TELEGRAM_ALLOWED_USERS=123456789,987654321
TELEGRAM_HOME_CHANNEL=-1009876543210
TELEGRAM_GROUP_ALLOWED_USERS=123456789
DISCORD_BOT_TOKEN=fake.discord.token
DISCORD_ALLOWED_USERS=111111111111111111
DISCORD_ALLOWED_ROLES=222
SLACK_ALLOW_ALL_USERS=false
WHATSAPP_ENABLED=true
";

fn hermes_fixture(root: &Path) {
    write(root, "config.yaml", HERMES_CONFIG);
    write(root, ".env", HERMES_ENV);
    write(root, "SOUL.md", "You are a terse sysadmin.\n");
    write(
        root,
        "memories/MEMORY.md",
        "Project uses pnpm.\n§\nDeploys go through CI only.\n§\n\n",
    );
    write(
        root,
        "memories/USER.md",
        "\u{feff}User is called Robin.\n§\nLikes dark mode.\n",
    );
    write(
        root,
        "skills/devops/k8s-debug/SKILL.md",
        "---\nname: k8s-debug\ndescription: Debug pods\n---\nSteps\n",
    );
    write(
        root,
        "skills/core/web-search/SKILL.md",
        "---\nname: web-search\ndescription: bundled\n---\nx\n",
    );
    write(root, "skills/.bundled_manifest", "web-search:0123abcd\n");
    write(
        root,
        "skills/.hub/cache/ignored/SKILL.md",
        "---\nname: ignored\n---\n",
    );
    let jobs = serde_json::json!({"jobs":[
        {"id":"a1","name":"Daily digest","prompt":"Write my digest","skills":["k8s-debug"],
         "schedule":{"kind":"cron","expr":"30 7 * * *"},"enabled":true,"deliver":"telegram"},
        {"id":"a2","name":"Watch disk","prompt":"Check disk","schedule":{"kind":"interval","minutes":20},
         "enabled":true,"state":"paused","deliver":"local","repeat":{"times":10,"completed":3}},
        {"id":"a3","name":"Done","prompt":"x","schedule":{"kind":"interval","minutes":5},
         "repeat":{"times":2,"completed":2}},
        {"id":"a4","name":"No prompt","schedule":{"kind":"cron","expr":"* * * * *"}}
    ],"updated_at":"2026-11-01T00:00:00Z"});
    write(root, "cron/jobs.json", &jobs.to_string());
}

#[test]
fn hermes_persona_memory_and_engine_mapping() {
    let tmp = tempfile::tempdir().unwrap();
    hermes_fixture(tmp.path());
    let plan = hermes::build_plan(tmp.path(), &opts(false)).unwrap();
    assert_eq!(plan.bot_names(), vec!["hermes".to_owned()]);
    let bot = &plan.bots[0];
    assert_eq!(bot.engine, EngineKind::Codex);
    assert!(bot.persona.contains("You are a terse sysadmin."));
    assert!(bot.persona.contains("A patient mentor."));
    assert!(bot.persona.contains("Tone: warm"));
    assert!(bot.persona.contains("Always answer in English."));
    let objects: Vec<(&Option<String>, &str)> = plan
        .facts
        .iter()
        .map(|f| (&f.bot, f.object.as_str()))
        .collect();
    assert!(objects.contains(&(&Some("hermes".to_owned()), "Project uses pnpm.")));
    assert!(objects.contains(&(&Some("hermes".to_owned()), "Deploys go through CI only.")));
    assert!(objects.contains(&(&None, "User is called Robin.")));
    assert!(objects.contains(&(&None, "Likes dark mode.")));
    assert_eq!(plan.facts.len(), 4);

    // The seeded default SOUL.md is skipped.
    write(
        tmp.path(),
        "SOUL.md",
        "# Hermes Agent Persona\n<!-- edit me -->\nYou are Hermes Agent, built by Nous Research. Be direct.\n",
    );
    let plan = hermes::build_plan(tmp.path(), &opts(false)).unwrap();
    assert!(!plan.bots[0].persona.contains("Nous Research"));
    assert!(plan.skipped.iter().any(|s| s.what == "SOUL.md"));
}

#[test]
fn hermes_skills_skip_bundled_and_hub_and_mcp_servers_hide_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    hermes_fixture(tmp.path());
    let plan = hermes::build_plan(tmp.path(), &opts(false)).unwrap();
    let skills: Vec<&str> = plan
        .library
        .iter()
        .filter(|i| i.kind == LibraryItemKind::Skill)
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(skills, vec!["k8s-debug"]);
    assert!(plan.skipped.iter().any(|s| s.what == "skill `web-search`"));
    let gh = plan.library.iter().find(|i| i.name == "github").unwrap();
    assert!(gh.content.contains("${GITHUB_PERSONAL_ACCESS_TOKEN}"));
    assert!(!gh.content.contains("ghp_fake_token"));
    let remote: serde_json::Value = serde_json::from_str(
        &plan
            .library
            .iter()
            .find(|i| i.name == "remote")
            .unwrap()
            .content,
    )
    .unwrap();
    assert_eq!(remote["type"], "sse");
}

#[test]
fn hermes_cron_jobs_map_interval_pause_repeat_and_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    hermes_fixture(tmp.path());
    let plan = hermes::build_plan(tmp.path(), &opts(false)).unwrap();
    assert_eq!(plan.jobs.len(), 2);
    let digest = &plan.jobs[0];
    assert_eq!(digest.name, "daily-digest");
    assert_eq!(
        (digest.kind, digest.spec.as_str()),
        (JobKind::Cron, "30 7 * * *")
    );
    assert!(digest.prompt.contains("Use these skills: k8s-debug."));
    assert_eq!(digest.delivery, JobDelivery::ChannelPush);
    let disk = &plan.jobs[1];
    assert_eq!((disk.kind, disk.spec.as_str()), (JobKind::Every, "1200"));
    assert!(!disk.enabled);
    assert_eq!(disk.delivery, JobDelivery::InboxOnOutput);
    assert!(plan.notes.iter().any(|n| n.contains("limited to 10 runs")));
    assert!(plan.skipped.iter().any(|s| s.what == "cron job `Done`"));
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.what == "cron job `No prompt`")
    );
}

#[test]
fn hermes_channels_from_env_and_config() {
    let tmp = tempfile::tempdir().unwrap();
    hermes_fixture(tmp.path());
    let plan = hermes::build_plan(tmp.path(), &opts(false)).unwrap();
    let tg = plan
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Telegram)
        .unwrap();
    assert_eq!(
        tg.allowed_chat_ids,
        vec!["123456789", "987654321", "-1009876543210"]
    );
    assert_eq!(tg.allowed_user_ids, vec!["123456789"]);
    assert_eq!(tg.bot_token.source, TokenSource::Literal { value: None });
    let dc = plan
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Discord)
        .unwrap();
    assert_eq!(dc.allowed_user_ids, vec!["111111111111111111"]);
    assert_eq!(dc.allowed_chat_ids, vec!["888888888888888888"]);
    assert!(plan.notes.iter().any(|n| n.contains("role allowlists")));
    // No Slack token → no Slack section.
    assert!(!plan.channels.iter().any(|c| c.kind == ChannelKind::Slack));
    assert!(plan.skipped.iter().any(|s| s.what == "WhatsApp channel"));

    let with = hermes::build_plan(tmp.path(), &opts(true)).unwrap();
    let tg = with
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Telegram)
        .unwrap();
    assert_eq!(
        tg.bot_token.source,
        TokenSource::Literal {
            value: Some("999999:FAKE-hermes-telegram".to_owned())
        }
    );
}

#[test]
fn hermes_profiles_resolve_from_active_profile_and_flag() {
    let tmp = tempfile::tempdir().unwrap();
    hermes_fixture(tmp.path());
    write(tmp.path(), "profiles/work/SOUL.md", "Work persona.\n");
    write(tmp.path(), "active_profile", "work\n");
    let root = hermes::discover_root(Some(tmp.path()), None).unwrap();
    assert_eq!(root, tmp.path().join("profiles").join("work"));
    let plan = hermes::build_plan(&root, &opts(false)).unwrap();
    assert_eq!(plan.bot_names(), vec!["hermes-work".to_owned()]);
    let root = hermes::discover_root(Some(tmp.path()), Some("default")).unwrap();
    assert_eq!(root, tmp.path());
    assert!(hermes::discover_root(Some(tmp.path()), Some("missing")).is_err());
    assert!(openclaw::discover_root(Some(&tmp.path().join("nope")), None).is_err());
}

// ── Apply against a stateful mock daemon ────────────────────────────────────

#[derive(Default)]
struct MockState {
    bots: Vec<Bot>,
    library: Vec<LibraryItem>,
    assigned: HashMap<Uuid, Vec<Uuid>>,
    jobs: Vec<Job>,
    facts: Vec<MemoryFact>,
    frames: Vec<ClientFrame>,
}

fn hello_ack() -> ServerFrame {
    serde_json::from_value(serde_json::json!({
        "type": "hello_ack",
        "protocol_version": PROTOCOL_VERSION,
        "min_protocol_version": 1,
        "daemon_version": "0.0.0-test",
        "claude_version": null,
        "host_name": "mock",
    }))
    .unwrap()
}

fn handle(state: &mut MockState, frame: &ClientFrame) -> Vec<ServerFrame> {
    let now = Utc::now();
    match frame {
        ClientFrame::Hello { .. } => vec![hello_ack()],
        ClientFrame::ListBots => vec![ServerFrame::Bots {
            bots: state.bots.clone(),
        }],
        ClientFrame::CreateBot { spec } => {
            let bot = Bot {
                id: Uuid::new_v4(),
                name: spec.name.clone(),
                engine: spec.engine,
                model: spec.model.clone(),
                effort: spec.effort,
                auth_mode: spec.auth_mode.clone(),
                workspace_path: spec.workspace_path.clone(),
                persona: spec.persona.clone(),
                permissions: spec.permissions,
                acp: None,
                created_at: now,
                isolated_profile: None,
            };
            state.bots.push(bot.clone());
            let main_session = Session {
                id: Uuid::new_v4(),
                bot_id: bot.id,
                kind: SessionKind::Main,
                engine_session_id: Uuid::nil(),
                title: "Main".to_owned(),
                status: SessionStatus::Idle,
                parent_id: None,
                worktree_path: None,
                unread_count: 0,
                parked: None,
                last_seq: 0,
                pinned: false,
                archived: false,
                context: None,
                created_at: now,
                updated_at: now,
            };
            vec![ServerFrame::BotCreated { bot, main_session }]
        }
        ClientFrame::ListLibrary => vec![ServerFrame::Library {
            items: state.library.clone(),
        }],
        ClientFrame::CreateLibraryItem { spec } => {
            state.library.push(LibraryItem {
                id: Uuid::new_v4(),
                kind: spec.kind,
                name: spec.name.clone(),
                description: spec.description.clone(),
                content: spec.content.clone(),
                created_at: now,
            });
            vec![ServerFrame::Library {
                items: state.library.clone(),
            }]
        }
        ClientFrame::AssignLibraryItem {
            bot_id, item_id, ..
        } => {
            let ids = state.assigned.entry(*bot_id).or_default();
            if !ids.contains(item_id) {
                ids.push(*item_id);
            }
            vec![ServerFrame::BotLibrary {
                bot_id: *bot_id,
                item_ids: ids.clone(),
            }]
        }
        ClientFrame::ListJobs { bot_id } => vec![ServerFrame::Jobs {
            jobs: state
                .jobs
                .iter()
                .filter(|j| bot_id.is_none_or(|b| j.bot_id == b))
                .cloned()
                .collect(),
        }],
        ClientFrame::CreateJob { spec } => {
            let job = Job {
                id: Uuid::new_v4(),
                bot_id: spec.bot_id,
                name: spec.name.clone(),
                kind: spec.kind,
                spec: spec.spec.clone(),
                prompt: spec.prompt.clone(),
                target: spec.target,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: spec.quota_policy,
                action: spec.action.clone(),
                delivery: spec.delivery,
                use_local_tz: spec.use_local_tz,
                timezone: spec.timezone.clone(),
                deliver_to: spec.deliver_to.clone(),
                enabled: true,
                webhook_secret: None,
                next_run_at: None,
                last_run_at: None,
                created_at: now,
            };
            state.jobs.push(job.clone());
            vec![ServerFrame::JobUpdated { job }]
        }
        ClientFrame::ToggleJob { job_id, enabled } => {
            let job = state.jobs.iter_mut().find(|j| j.id == *job_id).unwrap();
            job.enabled = *enabled;
            vec![ServerFrame::JobUpdated { job: job.clone() }]
        }
        ClientFrame::RememberMemory { spec } => {
            state.facts.push(MemoryFact {
                id: Uuid::new_v4(),
                bot_id: spec.bot_id,
                subject: spec.subject.clone(),
                predicate: spec.predicate.clone(),
                object: spec.object.clone(),
                valid_from: now,
                valid_until: None,
                observed_at: now,
                source_session_id: None,
                source_seq: None,
                epistemic: spec.epistemic,
                base_salience: 0.0,
                access_count: 0,
                superseded_by: None,
                invalidation_reason: None,
            });
            Vec::new()
        }
        ClientFrame::ListMemory { .. } => vec![ServerFrame::MemoryList {
            facts: state.facts.clone(),
            stats: MemoryStats::default(),
        }],
        _ => Vec::new(),
    }
}

async fn mock_daemon() -> (String, Arc<Mutex<MockState>>) {
    crate::client::set_cli_data_dir(std::env::temp_dir().join("hespa-cli-mock-daemon-no-token"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(MockState::default()));
    let shared = Arc::clone(&state);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let shared = Arc::clone(&shared);
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else { continue };
                    let frame: ClientFrame = serde_json::from_str(text.as_str()).unwrap();
                    // Ping is the CLI's barrier against daemons without request ids.
                    if matches!(frame, ClientFrame::Ping) {
                        let json = serde_json::to_string(&ServerFrame::Pong).unwrap();
                        if ws.send(Message::Text(json.into())).await.is_err() {
                            return;
                        }
                        continue;
                    }
                    let replies = {
                        let mut st = shared.lock().unwrap();
                        let r = handle(&mut st, &frame);
                        st.frames.push(frame);
                        r
                    };
                    for r in replies {
                        let json = serde_json::to_string(&r).unwrap();
                        if ws.send(Message::Text(json.into())).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    (url, state)
}

#[tokio::test]
async fn apply_is_idempotent_and_writes_config_and_original_files() {
    let src = tempfile::tempdir().unwrap();
    openclaw_fixture(src.path());
    let hespa = tempfile::tempdir().unwrap();
    let ctx = ApplyContext {
        config_path: hespa.path().join("config").join("config.toml"),
        bots_dir: hespa.path().join("bots"),
        data_dir: hespa.path().join("data"),
    };
    let plan = openclaw::build_plan(src.path(), &opts(false)).unwrap();
    let (url, state) = mock_daemon().await;

    let mut ws = connect_and_hello(&url).await.unwrap();
    let report = apply_plan(&mut ws, &plan, &ctx).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    {
        let st = state.lock().unwrap();
        assert_eq!(st.bots.len(), 2);
        let molty = st.bots.iter().find(|b| b.name == "molty").unwrap();
        assert!(molty.persona.contains("Molty"));
        assert_eq!(
            molty.workspace_path,
            ctx.bots_dir.join("molty").display().to_string()
        );
        assert_eq!(st.library.len(), plan.library.len());
        let weather = st.library.iter().find(|i| i.name == "weather").unwrap();
        assert!(st.assigned[&molty.id].contains(&weather.id));
        assert_eq!(st.jobs.len(), 3);
        assert!(
            !st.jobs
                .iter()
                .find(|j| j.name == "poll-feeds")
                .unwrap()
                .enabled
        );
        assert_eq!(st.facts.len(), plan.facts.len());
        let global = st.facts.iter().find(|f| f.object == "Sam").unwrap();
        assert_eq!(global.bot_id, None);
        let scoped = st
            .facts
            .iter()
            .find(|f| f.object.contains("atlas"))
            .unwrap();
        assert_eq!(scoped.bot_id, Some(molty.id));
    }
    // Originals copied into the workspace; config sections written; no secrets copied.
    let originals = ctx.bots_dir.join("molty").join("imported").join("openclaw");
    assert!(originals.join("SOUL.md").is_file());
    assert!(originals.join("HEARTBEAT.md").is_file());
    let cfg = crate::config::load_config_readonly(&ctx.config_path).unwrap();
    let tg = cfg.telegram.unwrap();
    assert_eq!(tg.bot_token_env, "HESPA_TELEGRAM_TOKEN");
    assert_eq!(
        tg.allowed_chat_ids,
        vec![111_111_111, 222_222_222, -1_001_234_567_890]
    );
    assert_eq!(tg.allowed_user_ids, vec![333_333_333]);
    assert_eq!(tg.default_bot, "molty");
    assert_eq!(cfg.discord.unwrap().bot_token_env, "MY_DISCORD_TOKEN");
    let slack = cfg.slack.unwrap();
    assert_eq!(slack.bot_token_env, "SLACK_BOT_TOKEN");
    assert_eq!(slack.app_token_env, "HESPA_SLACK_APP_TOKEN");
    assert!(report.config_changes.iter().any(|c| c.contains("@someone")));
    assert!(!crate::config::secrets_env_path(&ctx.data_dir).exists());

    // Second run: nothing new.
    let frames_before = state.lock().unwrap().frames.len();
    let mut ws = connect_and_hello(&url).await.unwrap();
    let report = apply_plan(&mut ws, &plan, &ctx).await.unwrap();
    assert!(report.created.is_empty(), "{:?}", report.created);
    assert!(report.failed.is_empty());
    assert!(report.kept.iter().any(|k| k == "bot `molty`"));
    assert!(report.kept.iter().any(|k| k.contains("[telegram]")));
    let st = state.lock().unwrap();
    assert_eq!(st.bots.len(), 2);
    assert_eq!(st.jobs.len(), 3);
    assert_eq!(st.facts.len(), plan.facts.len());
    let new_frames = &st.frames[frames_before..];
    assert!(!new_frames.iter().any(|f| matches!(
        f,
        ClientFrame::CreateBot { .. }
            | ClientFrame::CreateJob { .. }
            | ClientFrame::CreateLibraryItem { .. }
            | ClientFrame::RememberMemory { .. }
    )));

    // The rendered report marks everything as already present.
    let text = render_plan(&plan, Some(&report.before), true);
    assert!(text.contains("= molty"));
    assert!(text.contains("0 new, 5 already present"));
}

#[tokio::test]
async fn include_secrets_writes_private_secrets_env() {
    let src = tempfile::tempdir().unwrap();
    hermes_fixture(src.path());
    let hespa = tempfile::tempdir().unwrap();
    let ctx = ApplyContext {
        config_path: hespa.path().join("config.toml"),
        bots_dir: hespa.path().join("bots"),
        data_dir: hespa.path().join("data"),
    };
    fs::write(&ctx.config_path, "# my own notes\n[tui]\nintro = false\n").unwrap();
    let plan = hermes::build_plan(src.path(), &opts(true)).unwrap();
    let (url, _state) = mock_daemon().await;
    let mut ws = connect_and_hello(&url).await.unwrap();
    let report = apply_plan(&mut ws, &plan, &ctx).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    // The user's config is extended, not rewritten.
    let cfg_text = fs::read_to_string(&ctx.config_path).unwrap();
    assert!(cfg_text.starts_with("# my own notes\n[tui]\nintro = false\n"));
    assert!(cfg_text.contains("# Added by `hespa import hermes`\n[telegram]"));
    assert!(cfg_text.contains("[discord]"));
    let cfg = crate::config::load_config_readonly(&ctx.config_path).unwrap();
    assert!(!cfg.tui.intro);
    assert_eq!(cfg.telegram.unwrap().allowed_user_ids, vec![123_456_789]);
    let secrets = crate::config::secrets_env_path(&ctx.data_dir);
    let body = fs::read_to_string(&secrets).unwrap();
    assert!(body.contains("HESPA_TELEGRAM_TOKEN=999999:FAKE-hermes-telegram"));
    assert!(body.contains("HESPA_DISCORD_TOKEN=fake.discord.token"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&secrets).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        crate::config::lookup_secrets_env(&secrets, "HESPA_TELEGRAM_TOKEN").as_deref(),
        Some("999999:FAKE-hermes-telegram")
    );
    // Re-running changes nothing in secrets.env.
    let mut ws = connect_and_hello(&url).await.unwrap();
    let report = apply_plan(&mut ws, &plan, &ctx).await.unwrap();
    assert!(
        report.config_changes.is_empty(),
        "{:?}",
        report.config_changes
    );
}

#[test]
fn dry_run_plan_lists_sections_marks_and_hints() {
    let tmp = tempfile::tempdir().unwrap();
    openclaw_fixture(tmp.path());
    let plan = openclaw::build_plan(tmp.path(), &opts(false)).unwrap();
    let text = render_plan(&plan, None, false);
    for needle in [
        "Plan: OpenClaw from",
        "daemon not reachable",
        "Bots (2)",
        "+ molty",
        "Memory facts (5 new, 0 already present)",
        "Library (",
        "Routines (3)",
        "(disabled)",
        "Channels (3)",
        "token: set HESPA_TELEGRAM_TOKEN (re-run with --include-secrets to copy it)",
        "token: reads $MY_DISCORD_TOKEN",
        "Skipped (",
        "Dry run: nothing was changed.",
    ] {
        assert!(text.contains(needle), "missing `{needle}` in:\n{text}");
    }
}

#[test]
fn secrets_env_with_open_permissions_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("secrets.env");
    fs::write(&path, "A=1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(crate::config::lookup_secrets_env(&path, "A"), None);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(
        crate::config::lookup_secrets_env(&path, "A").as_deref(),
        Some("1")
    );
    assert_eq!(crate::config::lookup_secrets_env(&path, "B"), None);
}

#[tokio::test]
async fn gallery_recipe_is_created_once_per_bot() {
    let (url, state) = mock_daemon().await;
    let bot_id = Uuid::new_v4();
    let recipe = hespa_proto::find_gallery_recipe("ci-triage").unwrap();
    let mut ws = connect_and_hello(&url).await.unwrap();
    let (job, created) = crate::catalog_cmd::apply_gallery_recipe(&mut ws, &recipe, bot_id)
        .await
        .unwrap();
    assert!(created);
    assert_eq!((job.name.as_str(), job.bot_id), ("ci-triage", bot_id));
    let (again, created) = crate::catalog_cmd::apply_gallery_recipe(&mut ws, &recipe, bot_id)
        .await
        .unwrap();
    assert!(!created);
    assert_eq!(again.id, job.id);
    assert!(
        crate::catalog_cmd::format_created_job(&again, "coder", false)
            .starts_with("Kept existing routine `ci-triage`")
    );
    // Another bot gets its own routine.
    let (_, created) = crate::catalog_cmd::apply_gallery_recipe(&mut ws, &recipe, Uuid::new_v4())
        .await
        .unwrap();
    assert!(created);
    assert_eq!(state.lock().unwrap().jobs.len(), 2);
}
