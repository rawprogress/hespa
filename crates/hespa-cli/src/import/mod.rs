//! `hespa import openclaw|hermes [path]`: switch from another agent harness.
//!
//! Reads the source harness's on-disk state (never modifies it), builds an
//! [`ImportPlan`], prints it (default: dry run) and with `--apply` executes it through
//! the daemon (bots, memory facts, library skills / MCP servers, routines) plus the
//! local `config.toml` (channel sections). Re-running is idempotent: everything is
//! matched by name (bots, library items, routines per bot) or exact content (memory
//! facts) and existing state is kept.
//!
//! Secrets are never copied unless `--include-secrets` is given; otherwise the plan
//! prints which environment variable to set.

mod common;
pub mod hermes;
pub mod openclaw;
mod text;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use hespa_proto::{
    AuthMode, ClientFrame, CreateBotSpec, CreateJobSpec, CreateLibraryItemSpec, DiscordConfig,
    EngineKind, EpistemicState, HespaConfig, JobAction, JobDelivery, JobKind, JobTarget,
    LibraryItemKind, PermissionMode, QuotaPolicy, ReasoningEffort, RememberFactSpec, ServerFrame,
    SlackConfig, TelegramConfig,
};
use serde::Serialize;
use uuid::Uuid;

use crate::client::{WsStream, connect_and_hello, recv_frame, send_frame};
use crate::commands::CliEngineKind;

/// Source harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportSource {
    Openclaw,
    Hermes,
}

impl ImportSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Openclaw => "OpenClaw",
            Self::Hermes => "Hermes",
        }
    }

    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::Openclaw => "openclaw",
            Self::Hermes => "hermes",
        }
    }
}

/// `hespa import` arguments.
#[derive(Debug, Clone, clap::Args)]
pub struct ImportArgs {
    /// Harness to import from.
    #[arg(value_enum)]
    pub source: ImportSource,
    /// State directory (or config file). Default: auto-detect (`$OPENCLAW_STATE_DIR` /
    /// `~/.openclaw`, `$HERMES_HOME` / `~/.hermes`).
    pub path: Option<PathBuf>,
    /// Execute the plan. Without it, only print what would be imported (dry run).
    #[arg(long)]
    pub apply: bool,
    /// Copy channel tokens into `<data_dir>/secrets.env` (mode 0600) and keep literal MCP
    /// secrets in library items. Without it, the plan prints which variables to set.
    #[arg(long)]
    pub include_secrets: bool,
    /// Engine for imported bots (default: inferred from the source model, else Claude Code).
    #[arg(long, value_enum)]
    pub engine: Option<CliEngineKind>,
    /// Name for the imported bot when the source has a single agent.
    #[arg(long)]
    pub bot: Option<String>,
    /// Source profile (OpenClaw `--profile`, Hermes `profiles/<name>`). Default: the active one.
    #[arg(long)]
    pub profile: Option<String>,
}

/// Options the parsers need.
#[derive(Debug, Clone, Default)]
pub struct ParseOptions {
    pub include_secrets: bool,
    pub engine: Option<EngineKind>,
    pub bot_name: Option<String>,
    pub profile: Option<String>,
}

/// A bot to create (or reuse by name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedBot {
    pub name: String,
    pub engine: EngineKind,
    pub persona: String,
    /// Source model string, informational only (engine CLIs pick their own models).
    pub source_model: Option<String>,
    /// Original files copied (if absent) into `<workspace>/imported/<source>/`.
    pub files: Vec<(String, String)>,
}

/// A memory fact (`bot = None` = global, shared by every bot).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct PlannedFact {
    pub bot: Option<String>,
    pub subject: String,
    pub predicate: String,
    pub object: String,
}

/// A library item (skill or MCP server) and the bots it is assigned to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedLibraryItem {
    pub kind: LibraryItemKind,
    pub name: String,
    pub description: String,
    pub content: String,
    pub assign_to: Vec<String>,
    pub source: String,
}

/// A routine to create on a bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedJob {
    pub bot: String,
    pub name: String,
    pub kind: JobKind,
    pub spec: String,
    pub prompt: String,
    pub enabled: bool,
    pub delivery: JobDelivery,
    pub use_local_tz: bool,
    /// IANA time zone of the source schedule (`None` = host local time / UTC).
    pub timezone: Option<String>,
}

/// Channel bridge kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Telegram,
    Discord,
    Slack,
}

impl ChannelKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Discord => "Discord",
            Self::Slack => "Slack",
        }
    }
}

/// Where a channel token comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TokenSource {
    /// The source already reads it from this environment variable: reuse the name.
    Env { var: String },
    /// A literal value. `value` is only filled with `--include-secrets`.
    Literal {
        #[serde(skip)]
        value: Option<String>,
    },
    /// Not importable (exec/secret-store reference, missing): set it by hand.
    Manual { hint: String },
}

/// One token a channel needs: the Hespa env var name and where the value comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedToken {
    pub env_name: String,
    pub source: TokenSource,
}

/// A channel section for `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedChannel {
    pub kind: ChannelKind,
    pub bot_token: PlannedToken,
    /// Slack only: the Socket Mode app token.
    pub app_token: Option<PlannedToken>,
    /// Telegram chat ids / Discord + Slack channel ids.
    pub allowed_chat_ids: Vec<String>,
    pub allowed_user_ids: Vec<String>,
    pub default_bot: String,
}

/// Something deliberately not imported, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub what: String,
    pub reason: String,
}

/// Everything one import would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportPlan {
    pub source: ImportSource,
    pub root: PathBuf,
    pub bots: Vec<PlannedBot>,
    pub facts: Vec<PlannedFact>,
    pub library: Vec<PlannedLibraryItem>,
    pub jobs: Vec<PlannedJob>,
    pub channels: Vec<PlannedChannel>,
    pub skipped: Vec<Skipped>,
    pub notes: Vec<String>,
}

impl ImportPlan {
    pub fn new(source: ImportSource, root: PathBuf) -> Self {
        Self {
            source,
            root,
            bots: Vec::new(),
            facts: Vec::new(),
            library: Vec::new(),
            jobs: Vec::new(),
            channels: Vec::new(),
            skipped: Vec::new(),
            notes: Vec::new(),
        }
    }

    pub fn skip(&mut self, what: impl Into<String>, reason: impl Into<String>) {
        self.skipped.push(Skipped {
            what: what.into(),
            reason: reason.into(),
        });
    }

    /// Adds a fact unless the same one is already planned.
    pub fn add_fact(&mut self, fact: PlannedFact) {
        if !self.facts.contains(&fact) {
            self.facts.push(fact);
        }
    }

    /// Adds a library item; a second item with the same name only extends `assign_to`.
    pub fn add_library_item(&mut self, item: PlannedLibraryItem) {
        if let Some(existing) = self
            .library
            .iter_mut()
            .find(|i| i.name.eq_ignore_ascii_case(&item.name))
        {
            for bot in item.assign_to {
                if !existing.assign_to.contains(&bot) {
                    existing.assign_to.push(bot);
                }
            }
            return;
        }
        self.library.push(item);
    }

    /// Names of every planned bot.
    pub fn bot_names(&self) -> Vec<String> {
        self.bots.iter().map(|b| b.name.clone()).collect()
    }
}

/// Builds the plan for `args` (reads only the source harness's files).
pub fn build_plan(args: &ImportArgs) -> Result<ImportPlan> {
    let opts = ParseOptions {
        include_secrets: args.include_secrets,
        engine: args.engine.map(engine_from_cli),
        bot_name: args.bot.clone(),
        profile: args.profile.clone(),
    };
    match args.source {
        ImportSource::Openclaw => {
            let root = openclaw::discover_root(args.path.as_deref(), opts.profile.as_deref())?;
            openclaw::build_plan(&root, &opts)
        }
        ImportSource::Hermes => {
            let root = hermes::discover_root(args.path.as_deref(), opts.profile.as_deref())?;
            hermes::build_plan(&root, &opts)
        }
    }
}

const fn engine_from_cli(engine: CliEngineKind) -> EngineKind {
    match engine {
        CliEngineKind::Claude => EngineKind::ClaudeCode,
        CliEngineKind::Codex => EngineKind::Codex,
        CliEngineKind::Gemini => EngineKind::Gemini,
        CliEngineKind::Antigravity => EngineKind::Antigravity,
        CliEngineKind::Acp | CliEngineKind::OpenaiCompatible => EngineKind::Acp,
    }
}

/// Infers an engine from a `provider/model` string (falls back to Claude Code).
pub fn engine_for_model(model: Option<&str>, provider: Option<&str>) -> EngineKind {
    let hay = format!(
        "{} {}",
        provider.unwrap_or_default(),
        model.unwrap_or_default()
    )
    .to_ascii_lowercase();
    if hay.contains("openai") || hay.contains("gpt") || hay.contains("codex") {
        EngineKind::Codex
    } else if hay.contains("gemini") || hay.contains("google") {
        EngineKind::Gemini
    } else {
        EngineKind::ClaudeCode
    }
}

/// What already exists in Hespa (for idempotent planning and apply).
#[derive(Debug, Clone, Default)]
pub struct Existing {
    pub bots: HashMap<String, Uuid>,
    pub library: HashMap<String, Uuid>,
    /// `(bot_id, job name)`.
    pub jobs: HashSet<(Uuid, String)>,
    /// `(bot_id, subject, predicate, object)` of current facts.
    pub facts: HashSet<(Option<Uuid>, String, String, String)>,
    /// Channel sections already present in `config.toml`.
    pub channels: HashSet<&'static str>,
}

impl Existing {
    fn has_fact(&self, fact: &PlannedFact) -> bool {
        let bot_id = match &fact.bot {
            Some(name) => match self.bots.get(name) {
                Some(id) => Some(*id),
                None => return false,
            },
            None => None,
        };
        self.facts.contains(&(
            bot_id,
            fact.subject.clone(),
            fact.predicate.clone(),
            fact.object.clone(),
        ))
    }

    fn has_job(&self, job: &PlannedJob) -> bool {
        self.bots
            .get(&job.bot)
            .is_some_and(|id| self.jobs.contains(&(*id, job.name.clone())))
    }
}

fn channel_key(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Telegram => "telegram",
        ChannelKind::Discord => "discord",
        ChannelKind::Slack => "slack",
    }
}

/// Reads existing state from the daemon (bots, library, jobs, facts).
pub async fn load_existing(ws: &mut WsStream) -> Result<Existing> {
    let mut existing = Existing::default();
    send_frame(ws, &ClientFrame::ListBots).await?;
    let bots = loop {
        match recv_frame(ws).await? {
            ServerFrame::Bots { bots } => break bots,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    existing.bots = bots.into_iter().map(|b| (b.name, b.id)).collect();
    send_frame(ws, &ClientFrame::ListLibrary).await?;
    let items = loop {
        match recv_frame(ws).await? {
            ServerFrame::Library { items } => break items,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    existing.library = items
        .into_iter()
        .map(|i| (i.name.to_ascii_lowercase(), i.id))
        .collect();
    send_frame(ws, &ClientFrame::ListJobs { bot_id: None }).await?;
    let jobs = loop {
        match recv_frame(ws).await? {
            ServerFrame::Jobs { jobs } => break jobs,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    existing.jobs = jobs.into_iter().map(|j| (j.bot_id, j.name)).collect();
    existing.facts = list_facts(ws).await?;
    Ok(existing)
}

async fn list_facts(ws: &mut WsStream) -> Result<HashSet<(Option<Uuid>, String, String, String)>> {
    send_frame(
        ws,
        &ClientFrame::ListMemory {
            bot_id: None,
            include_invalidated: false,
            limit: 100_000,
        },
    )
    .await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::MemoryList { facts, .. } => {
                return Ok(facts
                    .into_iter()
                    .filter(|f| f.valid_until.is_none())
                    .map(|f| (f.bot_id, f.subject, f.predicate, f.object))
                    .collect());
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// Status of one planned action against existing state.
fn mark(exists: bool) -> &'static str {
    if exists { "=" } else { "+" }
}

/// Human-readable plan / report. `existing = None` when the daemon was unreachable.
pub fn render_plan(plan: &ImportPlan, existing: Option<&Existing>, applied: bool) -> String {
    let ex = existing.cloned().unwrap_or_default();
    let mut out = String::new();
    let verb = if applied { "Imported" } else { "Plan" };
    out.push_str(&format!(
        "{verb}: {} from {}\n",
        plan.source.label(),
        plan.root.display()
    ));
    if existing.is_none() {
        out.push_str("  (daemon not reachable: existing Hespa state not checked)\n");
    }
    out.push_str("  Legend: + new   = already in Hespa (kept)   - skipped\n");

    out.push_str(&format!("\nBots ({})\n", plan.bots.len()));
    for b in &plan.bots {
        let persona = text::first_line(&b.persona, 60);
        out.push_str(&format!(
            "  {} {:<20} engine={:<12} persona: {}\n",
            mark(ex.bots.contains_key(&b.name)),
            b.name,
            b.engine.display_name(),
            if persona.is_empty() {
                "(none)".to_owned()
            } else {
                persona
            }
        ));
        if !b.files.is_empty() {
            let names: Vec<&str> = b.files.iter().map(|(n, _)| n.as_str()).collect();
            out.push_str(&format!(
                "      originals → <workspace>/imported/{}/: {}\n",
                source_dir(plan.source),
                names.join(", ")
            ));
        }
    }

    let new_facts = plan.facts.iter().filter(|f| !ex.has_fact(f)).count();
    out.push_str(&format!(
        "\nMemory facts ({} new, {} already present)\n",
        new_facts,
        plan.facts.len() - new_facts
    ));
    for f in plan.facts.iter().take(12) {
        out.push_str(&format!(
            "  {} [{}] {} | {} | {}\n",
            mark(ex.has_fact(f)),
            f.bot.as_deref().unwrap_or("global"),
            f.subject,
            f.predicate,
            text::first_line(&f.object, 70)
        ));
    }
    if plan.facts.len() > 12 {
        out.push_str(&format!("  … and {} more\n", plan.facts.len() - 12));
    }

    out.push_str(&format!("\nLibrary ({})\n", plan.library.len()));
    for item in &plan.library {
        out.push_str(&format!(
            "  {} {:<5} {:<24} → {}  ({})\n",
            mark(ex.library.contains_key(&item.name.to_ascii_lowercase())),
            item.kind.as_str(),
            item.name,
            if item.assign_to.is_empty() {
                "unassigned".to_owned()
            } else {
                item.assign_to.join(", ")
            },
            item.source
        ));
    }

    out.push_str(&format!("\nRoutines ({})\n", plan.jobs.len()));
    for j in &plan.jobs {
        out.push_str(&format!(
            "  {} {:<24} bot={:<14} {} {}{}\n",
            mark(ex.has_job(j)),
            j.name,
            j.bot,
            j.kind.as_str(),
            j.spec,
            if j.enabled { "" } else { "  (disabled)" }
        ));
    }

    out.push_str(&format!("\nChannels ({})\n", plan.channels.len()));
    for c in &plan.channels {
        let key = channel_key(c.kind);
        out.push_str(&format!(
            "  {} [{key}] chats/channels={} users={} default_bot={}\n",
            mark(ex.channels.contains(key)),
            c.allowed_chat_ids.len(),
            c.allowed_user_ids.len(),
            c.default_bot
        ));
        for token in std::iter::once(&c.bot_token).chain(c.app_token.iter()) {
            out.push_str(&format!("      {}\n", token_line(token)));
        }
    }

    if !plan.skipped.is_empty() {
        out.push_str(&format!("\nSkipped ({})\n", plan.skipped.len()));
        for s in &plan.skipped {
            out.push_str(&format!("  - {}: {}\n", s.what, s.reason));
        }
    }
    if !plan.notes.is_empty() {
        out.push_str("\nNotes\n");
        for n in &plan.notes {
            out.push_str(&format!("  • {n}\n"));
        }
    }
    if !applied {
        out.push_str("\nDry run: nothing was changed. Re-run with --apply to import.\n");
    }
    out
}

fn token_line(token: &PlannedToken) -> String {
    match &token.source {
        TokenSource::Env { var } => format!("token: reads ${var} (same variable as before)"),
        TokenSource::Literal { value: Some(_) } => format!(
            "token: copied to secrets.env as {} (--include-secrets)",
            token.env_name
        ),
        TokenSource::Literal { value: None } => format!(
            "token: set {} (re-run with --include-secrets to copy it)",
            token.env_name
        ),
        TokenSource::Manual { hint } => format!("token: set {} — {hint}", token.env_name),
    }
}

const fn source_dir(source: ImportSource) -> &'static str {
    match source {
        ImportSource::Openclaw => "openclaw",
        ImportSource::Hermes => "hermes",
    }
}

/// Paths the apply step writes to outside the daemon.
#[derive(Debug, Clone)]
pub struct ApplyContext {
    pub config_path: PathBuf,
    pub bots_dir: PathBuf,
    /// Hespa data directory (`secrets.env` lives here).
    pub data_dir: PathBuf,
}

/// Executes the plan against the daemon and `config.toml`.
pub async fn apply_plan(
    ws: &mut WsStream,
    plan: &ImportPlan,
    ctx: &ApplyContext,
) -> Result<ApplyReport> {
    let mut report = ApplyReport::default();
    let mut existing = load_existing(ws).await?;
    existing.channels = existing_channels(&ctx.config_path);
    report.before = existing.clone();

    // 1. Bots.
    for bot in &plan.bots {
        let workspace = ctx.bots_dir.join(&bot.name);
        if let Some(id) = existing.bots.get(&bot.name).copied() {
            report.kept.push(format!("bot `{}`", bot.name));
            write_original_files(
                plan.source,
                bot,
                &existing_workspace(ws, id).await?,
                &mut report,
            );
            continue;
        }
        fs::create_dir_all(&workspace)
            .with_context(|| format!("failed creating {}", workspace.display()))?;
        send_frame(
            ws,
            &ClientFrame::CreateBot {
                spec: CreateBotSpec {
                    name: bot.name.clone(),
                    engine: bot.engine,
                    workspace_path: workspace.display().to_string(),
                    persona: bot.persona.clone(),
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions: PermissionMode::BypassPermissions,
                    acp: None,
                },
            },
        )
        .await?;
        let created = loop {
            match recv_frame(ws).await? {
                ServerFrame::BotCreated { bot: created, .. } if created.name == bot.name => {
                    break created;
                }
                ServerFrame::Error { message, .. } => {
                    bail!("creating bot `{}` failed: {message}", bot.name)
                }
                _ => {}
            }
        };
        existing.bots.insert(created.name.clone(), created.id);
        report.created.push(format!("bot `{}`", bot.name));
        write_original_files(plan.source, bot, &workspace, &mut report);
    }

    // 2. Library items + assignment.
    for item in &plan.library {
        let key = item.name.to_ascii_lowercase();
        let item_id = if let Some(id) = existing.library.get(&key).copied() {
            report
                .kept
                .push(format!("{} `{}`", item.kind.as_str(), item.name));
            id
        } else {
            send_frame(
                ws,
                &ClientFrame::CreateLibraryItem {
                    spec: CreateLibraryItemSpec {
                        kind: item.kind,
                        name: item.name.clone(),
                        description: item.description.clone(),
                        content: item.content.clone(),
                    },
                },
            )
            .await?;
            let items = loop {
                match recv_frame(ws).await? {
                    ServerFrame::Library { items } => break items,
                    ServerFrame::Error { message, .. } => {
                        report.failed.push(format!(
                            "{} `{}`: {message}",
                            item.kind.as_str(),
                            item.name
                        ));
                        break Vec::new();
                    }
                    _ => {}
                }
            };
            let Some(found) = items
                .into_iter()
                .find(|i| i.name.eq_ignore_ascii_case(&item.name))
            else {
                continue;
            };
            existing.library.insert(key, found.id);
            report
                .created
                .push(format!("{} `{}`", item.kind.as_str(), item.name));
            found.id
        };
        for bot_name in &item.assign_to {
            let Some(bot_id) = existing.bots.get(bot_name).copied() else {
                continue;
            };
            send_frame(
                ws,
                &ClientFrame::AssignLibraryItem {
                    bot_id,
                    item_id,
                    assigned: true,
                },
            )
            .await?;
            loop {
                match recv_frame(ws).await? {
                    ServerFrame::BotLibrary { .. } => break,
                    ServerFrame::Error { message, .. } => {
                        report
                            .failed
                            .push(format!("assign `{}` to `{bot_name}`: {message}", item.name));
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    // 3. Memory facts (fire-and-forget frames, confirmed by a final list round trip).
    let mut sent_facts = 0usize;
    for fact in &plan.facts {
        if existing.has_fact(fact) {
            continue;
        }
        let bot_id = match &fact.bot {
            Some(name) => match existing.bots.get(name) {
                Some(id) => Some(*id),
                None => continue,
            },
            None => None,
        };
        send_frame(
            ws,
            &ClientFrame::RememberMemory {
                spec: RememberFactSpec {
                    bot_id,
                    subject: fact.subject.clone(),
                    predicate: fact.predicate.clone(),
                    object: fact.object.clone(),
                    valid_from: None,
                    source_session_id: None,
                    source_seq: None,
                    epistemic: EpistemicState::Confirmed,
                    base_salience: None,
                },
            },
        )
        .await?;
        sent_facts += 1;
    }
    if sent_facts > 0 {
        send_frame(
            ws,
            &ClientFrame::ListMemory {
                bot_id: None,
                include_invalidated: false,
                limit: 100_000,
            },
        )
        .await?;
        loop {
            match recv_frame(ws).await? {
                ServerFrame::MemoryList { .. } => break,
                ServerFrame::Error { message, .. } => {
                    report.failed.push(format!("memory fact: {message}"));
                }
                _ => {}
            }
        }
        report.created.push(format!("{sent_facts} memory fact(s)"));
    }

    // 4. Routines.
    for job in &plan.jobs {
        if existing.has_job(job) {
            report
                .kept
                .push(format!("routine `{}` on `{}`", job.name, job.bot));
            continue;
        }
        let Some(bot_id) = existing.bots.get(&job.bot).copied() else {
            report
                .failed
                .push(format!("routine `{}`: bot `{}` missing", job.name, job.bot));
            continue;
        };
        send_frame(
            ws,
            &ClientFrame::CreateJob {
                spec: CreateJobSpec {
                    bot_id,
                    name: job.name.clone(),
                    kind: job.kind,
                    spec: job.spec.clone(),
                    prompt: job.prompt.clone(),
                    target: JobTarget::Thread,
                    active_hours: None,
                    idle_only: false,
                    pre_check_cmd: None,
                    quota_policy: QuotaPolicy::SkipWhenHigh,
                    action: JobAction::BotPrompt,
                    delivery: job.delivery,
                    use_local_tz: job.use_local_tz,
                    timezone: job.timezone.clone(),
                    deliver_to: Vec::new(),
                },
            },
        )
        .await?;
        let created = loop {
            match recv_frame(ws).await? {
                ServerFrame::JobUpdated { job: created }
                    if created.name == job.name && created.bot_id == bot_id =>
                {
                    break Some(created);
                }
                ServerFrame::Error { message, .. } => {
                    report
                        .failed
                        .push(format!("routine `{}`: {message}", job.name));
                    break None;
                }
                _ => {}
            }
        };
        let Some(created) = created else { continue };
        existing.jobs.insert((bot_id, job.name.clone()));
        if !job.enabled {
            send_frame(
                ws,
                &ClientFrame::ToggleJob {
                    job_id: created.id,
                    enabled: false,
                },
            )
            .await?;
        }
        report
            .created
            .push(format!("routine `{}` on `{}`", job.name, job.bot));
    }

    // 5. Channels → config.toml (+ secrets.env with --include-secrets).
    if !plan.channels.is_empty() {
        apply_channels(plan, &ctx.config_path, &ctx.data_dir, &mut report)?;
    }
    Ok(report)
}

async fn existing_workspace(ws: &mut WsStream, bot_id: Uuid) -> Result<PathBuf> {
    send_frame(ws, &ClientFrame::ListBots).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Bots { bots } => {
                return bots
                    .into_iter()
                    .find(|b| b.id == bot_id)
                    .map(|b| PathBuf::from(b.workspace_path))
                    .context("bot disappeared during import");
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// Copies the original source files into `<workspace>/imported/<source>/` (never
/// overwrites).
fn write_original_files(
    source: ImportSource,
    bot: &PlannedBot,
    workspace: &Path,
    report: &mut ApplyReport,
) {
    if bot.files.is_empty() {
        return;
    }
    let dir = workspace.join("imported").join(source_dir(source));
    if let Err(err) = fs::create_dir_all(&dir) {
        report
            .failed
            .push(format!("create {}: {err}", dir.display()));
        return;
    }
    for (name, content) in &bot.files {
        let path = dir.join(name);
        if path.exists() {
            continue;
        }
        if let Err(err) = fs::write(&path, content) {
            report
                .failed
                .push(format!("write {}: {err}", path.display()));
        }
    }
}

/// Outcome of `--apply`.
#[derive(Debug, Clone, Default)]
pub struct ApplyReport {
    pub created: Vec<String>,
    pub kept: Vec<String>,
    pub failed: Vec<String>,
    pub config_changes: Vec<String>,
    /// Hespa state before the import (for the `+` / `=` marks in the report).
    pub before: Existing,
}

fn parse_i64_ids(ids: &[String], what: &str, warnings: &mut Vec<String>) -> Vec<i64> {
    let mut out = Vec::new();
    for raw in ids {
        match raw.trim().parse::<i64>() {
            Ok(v) => {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
            Err(_) => warnings.push(format!(
                "Telegram {what} `{raw}` is not a numeric id; add it by hand (or approve via `hespa pairing`)"
            )),
        }
    }
    out
}

/// Channel sections to add to `config.toml`.
#[derive(Serialize)]
struct NewChannelSections {
    #[serde(skip_serializing_if = "Option::is_none")]
    telegram: Option<TelegramConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    discord: Option<DiscordConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slack: Option<SlackConfig>,
}

/// Appends the new sections to the end of `config.toml`, keeping the user's comments and
/// layout (the sections are known to be absent). The previous file goes to the backup ring.
fn append_config_sections(
    config_path: &Path,
    sections: &NewChannelSections,
    source: ImportSource,
) -> Result<()> {
    let body = toml::to_string_pretty(sections)?;
    if body.trim().is_empty() {
        return Ok(());
    }
    let mut raw = fs::read_to_string(config_path).unwrap_or_default();
    if !raw.is_empty() && !raw.ends_with('\n') {
        raw.push('\n');
    }
    raw.push_str(&format!(
        "\n# Added by `hespa import {}`\n{body}",
        source.cli_name()
    ));
    // Validate before writing: the result must still parse as a Hespa config.
    toml::from_str::<HespaConfig>(&raw).context("merged config.toml would be invalid")?;
    if config_path.exists() {
        crate::config::rotate_config_backup_ring(config_path)?;
    }
    let mut tmp = config_path.as_os_str().to_os_string();
    tmp.push(".import.tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, &raw)?;
    fs::rename(&tmp, config_path)
        .with_context(|| format!("failed to write {}", config_path.display()))?;
    Ok(())
}

/// Writes channel sections (only when absent) and, with `--include-secrets`, tokens to
/// `secrets.env`.
fn apply_channels(
    plan: &ImportPlan,
    config_path: &Path,
    data_dir: &Path,
    report: &mut ApplyReport,
) -> Result<()> {
    let existing: HespaConfig = crate::config::load_or_create_config(config_path)?;
    let mut cfg = NewChannelSections {
        telegram: existing.telegram.clone(),
        discord: existing.discord.clone(),
        slack: existing.slack.clone(),
    };
    let mut changed = false;
    let mut secrets: BTreeMap<String, String> = BTreeMap::new();
    let mut warnings = Vec::new();
    for ch in &plan.channels {
        for token in std::iter::once(&ch.bot_token).chain(ch.app_token.iter()) {
            if let TokenSource::Literal { value: Some(v) } = &token.source {
                secrets.insert(token.env_name.clone(), v.clone());
            }
        }
        match ch.kind {
            ChannelKind::Telegram if cfg.telegram.is_none() => {
                cfg.telegram = Some(TelegramConfig {
                    bot_token_env: ch.bot_token.env_name.clone(),
                    allowed_chat_ids: parse_i64_ids(&ch.allowed_chat_ids, "chat", &mut warnings),
                    allowed_user_ids: parse_i64_ids(&ch.allowed_user_ids, "user", &mut warnings),
                    default_bot: ch.default_bot.clone(),
                    whisper_cmd: None,
                    push_postfach: true,
                });
                changed = true;
                report.config_changes.push("added [telegram]".to_owned());
            }
            ChannelKind::Discord if cfg.discord.is_none() => {
                cfg.discord = Some(DiscordConfig {
                    bot_token_env: ch.bot_token.env_name.clone(),
                    allowed_channel_ids: ch.allowed_chat_ids.clone(),
                    allowed_user_ids: ch.allowed_user_ids.clone(),
                    default_bot: ch.default_bot.clone(),
                    push_postfach: true,
                });
                changed = true;
                report.config_changes.push("added [discord]".to_owned());
            }
            ChannelKind::Slack if cfg.slack.is_none() => {
                cfg.slack = Some(SlackConfig {
                    bot_token_env: ch.bot_token.env_name.clone(),
                    app_token_env: ch.app_token.as_ref().map_or_else(
                        || "HESPA_SLACK_APP_TOKEN".to_owned(),
                        |t| t.env_name.clone(),
                    ),
                    allowed_channel_ids: ch.allowed_chat_ids.clone(),
                    allowed_user_ids: ch.allowed_user_ids.clone(),
                    default_bot: ch.default_bot.clone(),
                    push_postfach: true,
                });
                changed = true;
                report.config_changes.push("added [slack]".to_owned());
            }
            kind => report
                .kept
                .push(format!("[{}] section in config.toml", channel_key(kind))),
        }
    }
    if changed {
        let added = NewChannelSections {
            telegram: cfg.telegram.filter(|_| existing.telegram.is_none()),
            discord: cfg.discord.filter(|_| existing.discord.is_none()),
            slack: cfg.slack.filter(|_| existing.slack.is_none()),
        };
        append_config_sections(config_path, &added, plan.source)?;
    }
    report.config_changes.extend(warnings);
    let mut written = 0;
    if !secrets.is_empty() {
        let path = crate::config::secrets_env_path(data_dir);
        written = crate::config::merge_secrets_env(&path, &secrets)?;
        if written > 0 {
            report.config_changes.push(format!(
                "wrote {written} token(s) to {} (mode 0600)",
                path.display()
            ));
        }
    }
    if changed || written > 0 {
        report.config_changes.push(
            "restart the daemon to start the channel bridges: hespa daemon stop && hespa daemon start".to_owned(),
        );
    }
    Ok(())
}

/// Report printed after `--apply`.
pub fn render_report(report: &ApplyReport) -> String {
    let mut out = String::new();
    out.push_str(&format!("\nCreated ({})\n", report.created.len()));
    for c in &report.created {
        out.push_str(&format!("  + {c}\n"));
    }
    if !report.kept.is_empty() {
        out.push_str(&format!("Kept existing ({})\n", report.kept.len()));
        for k in &report.kept {
            out.push_str(&format!("  = {k}\n"));
        }
    }
    if !report.config_changes.is_empty() {
        out.push_str("Config\n");
        for c in &report.config_changes {
            out.push_str(&format!("  • {c}\n"));
        }
    }
    if !report.failed.is_empty() {
        out.push_str(&format!("Failed ({})\n", report.failed.len()));
        for f in &report.failed {
            out.push_str(&format!("  ! {f}\n"));
        }
    }
    out
}

/// Fills `existing.channels` from `config.toml` (read-only).
fn existing_channels(config_path: &Path) -> HashSet<&'static str> {
    let mut out = HashSet::new();
    if let Ok(cfg) = crate::config::load_config_readonly(config_path) {
        if cfg.telegram.is_some() {
            out.insert("telegram");
        }
        if cfg.discord.is_some() {
            out.insert("discord");
        }
        if cfg.slack.is_some() {
            out.insert("slack");
        }
    }
    out
}

/// `hespa import …` entry point.
pub async fn run(
    ws_url: &str,
    config_path: &Path,
    bots_dir: &Path,
    data_dir: &Path,
    args: ImportArgs,
    json_output: bool,
) -> Result<()> {
    let plan = build_plan(&args)?;
    if !args.apply {
        let existing = match connect_and_hello(ws_url).await {
            Ok(mut ws) => load_existing(&mut ws).await.ok().map(|mut e| {
                e.channels = existing_channels(config_path);
                e
            }),
            Err(_) => None,
        };
        if json_output {
            println!("{}", serde_json::to_string_pretty(&plan)?);
        } else {
            print!("{}", render_plan(&plan, existing.as_ref(), false));
        }
        return Ok(());
    }
    let mut ws = connect_and_hello(ws_url)
        .await
        .context("the daemon must be running for --apply (start it with `hespa daemon start`)")?;
    let ctx = ApplyContext {
        config_path: config_path.to_path_buf(),
        bots_dir: bots_dir.to_path_buf(),
        data_dir: data_dir.to_path_buf(),
    };
    let report = apply_plan(&mut ws, &plan, &ctx).await?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "plan": plan,
                "created": report.created,
                "kept": report.kept,
                "failed": report.failed,
                "config": report.config_changes,
            }))?
        );
    } else {
        print!("{}", render_plan(&plan, Some(&report.before), true));
        print!("{}", render_report(&report));
    }
    if !report.failed.is_empty() {
        bail!("{} item(s) failed to import", report.failed.len());
    }
    Ok(())
}
