use super::*;

#[derive(Debug, Subcommand)]
pub enum JobAction {
    List {
        #[arg(long)]
        bot: Option<String>,
    },
    /// Ready-made routine recipes (morning briefing, CI triage, dependency audit, PR
    /// review via webhook, home-server checks, weekly memory review).
    Recipes,
    /// Create a routine from a recipe (see `hespa job recipes`) on a bot.
    FromRecipe {
        /// Recipe id, e.g. `morning-briefing`.
        recipe: String,
        #[arg(long)]
        bot: String,
    },
    Create {
        #[arg(long)]
        bot: String,

        #[arg(long)]
        name: String,

        #[arg(long, value_enum)]
        kind: CliJobKind,

        /// Cron expression, interval seconds, one-shot time for `at` (`+2h`, `tomorrow 09:00`,
        /// `fri 18:00`, ISO 8601), webhook label, directory path (file-watch), feed URL with
        /// options (feed-watch) or calendar URL / .ics path with options (calendar-watch).
        #[arg(long)]
        spec: String,

        /// Prompt text for `bot-prompt` actions, reminder text for `reminder`, extra
        /// instructions for `digest --summarize` (optional/empty for system actions).
        #[arg(long, default_value = "")]
        prompt: String,

        /// Routine action (`bot-prompt`, `reminder`, `digest`, `evolve-a`, `evolve-b`,
        /// `backup`, `playbook-queue`, `epic-report`).
        #[arg(long, value_enum, default_value_t = CliJobAction::BotPrompt)]
        action: CliJobAction,

        /// Let the bot summarize the digest instead of sending the plain list (for `--action digest`).
        #[arg(long)]
        summarize: bool,

        /// Evolution Layer-B campaign UUID (required for `--action evolve-b`).
        #[arg(long)]
        campaign: Option<Uuid>,

        /// Playbook name (required for `--action playbook-queue`).
        #[arg(long)]
        playbook: Option<String>,

        /// Kanban board for `--action epic-report` (omit for every board with tasks).
        #[arg(long)]
        board: Option<String>,

        /// Optional backup destination directory (for `--action backup`).
        #[arg(long)]
        backup_dir: Option<PathBuf>,

        /// Number of automatic backup snapshots to retain (for `--action backup`).
        #[arg(long)]
        keep_last: Option<u32>,

        /// Output delivery policy (`silent`, `inbox-on-output`, `inbox-always`, `channel-push`, `digest`).
        #[arg(long, value_enum, default_value_t = CliJobDelivery::InboxOnOutput)]
        delivery: CliJobDelivery,

        /// Delivery targets (repeatable or comma-separated): `inbox`, `ntfy`,
        /// `telegram[:chat_id]`, `discord[:channel_id]`, `slack[:channel_id]`, `matrix[:room_id]`,
        /// `signal[:number]`, `email[:address]`. Default: Inbox.
        #[arg(long = "to", value_name = "TARGET")]
        deliver_to: Vec<String>,

        /// IANA time zone for cron, active-hours and `at` times (e.g. `Europe/Berlin`).
        #[arg(long, conflicts_with = "utc")]
        timezone: Option<String>,

        /// Evaluate cron expressions and active-hours in UTC instead of the host local timezone.
        #[arg(long)]
        utc: bool,

        #[arg(long, value_enum, default_value_t = CliJobTarget::Thread)]
        target: CliJobTarget,

        #[arg(long)]
        active_hours: Option<String>,

        #[arg(long)]
        idle_only: bool,

        /// Zero-token pre-check shell command (exit 0 + empty stdout skips LLM wakeup).
        #[arg(long)]
        pre_check: Option<String>,

        /// Deprecated and ignored: jobs are never skipped because of engine usage.
        #[arg(long, value_enum, default_value_t = CliQuotaPolicy::SkipWhenHigh, hide = true)]
        quota_policy: CliQuotaPolicy,
    },
    /// Update an existing scheduled job / routine in place.
    Update {
        /// Routine id, unique id prefix or name.
        job_id: String,

        #[arg(long)]
        name: Option<String>,

        #[arg(long, value_enum)]
        kind: Option<CliJobKind>,

        #[arg(long)]
        spec: Option<String>,

        #[arg(long)]
        prompt: Option<String>,

        #[arg(long, conflicts_with = "clear_active_hours")]
        active_hours: Option<String>,

        #[arg(long, conflicts_with = "active_hours")]
        clear_active_hours: bool,

        #[arg(long, conflicts_with = "clear_pre_check")]
        pre_check: Option<String>,

        #[arg(long, conflicts_with = "pre_check")]
        clear_pre_check: bool,

        #[arg(long, value_enum)]
        delivery: Option<CliJobDelivery>,

        /// Replace the delivery targets (repeatable or comma-separated).
        #[arg(long = "to", value_name = "TARGET", conflicts_with = "clear_to")]
        deliver_to: Vec<String>,

        /// Remove all delivery targets (deliver to the Inbox again).
        #[arg(long, conflicts_with = "deliver_to")]
        clear_to: bool,

        /// Set the IANA time zone (e.g. `America/New_York`).
        #[arg(long, conflicts_with = "clear_timezone")]
        timezone: Option<String>,

        /// Remove the job's time zone (use the host or UTC setting again).
        #[arg(long, conflicts_with = "timezone")]
        clear_timezone: bool,

        #[arg(long, conflicts_with = "disable")]
        enable: bool,

        #[arg(long, conflicts_with = "enable")]
        disable: bool,

        #[arg(long, conflicts_with = "local_tz")]
        utc: bool,

        #[arg(long, conflicts_with = "utc")]
        local_tz: bool,
    },
    /// Schedule a one-shot reminder that sends a fixed text (no LLM call).
    ///
    /// Examples: `hespa job remind +2h "Stretch"`, `hespa job remind "tomorrow 09:00"
    /// "Call the bank" --to telegram:123456`, `hespa job remind "fri 18:00" "Weekly review"`.
    Remind {
        /// When: `+2h`, `+30m`, `in 45 minutes`, `tomorrow 09:00`, `morgen 9:00`, `fri 18:00`,
        /// `18:00`, or ISO 8601.
        when: String,

        /// Reminder text.
        text: String,

        /// Delivery targets (repeatable or comma-separated); default: Inbox.
        #[arg(long = "to", value_name = "TARGET")]
        deliver_to: Vec<String>,

        /// Bot that owns the reminder (default: the first bot).
        #[arg(long)]
        bot: Option<String>,

        /// IANA time zone for the time expression (default: host time zone).
        #[arg(long)]
        timezone: Option<String>,

        /// Job name (default: derived from the text).
        #[arg(long)]
        name: Option<String>,
    },
    /// Trigger a scheduled job / routine immediately and print its execution outcome.
    Run {
        /// Routine id, unique id prefix or name.
        job_id: String,
    },
    /// List durable run history for a specific routine or across all routines.
    Runs {
        /// Routine id, unique id prefix or name.
        job_id: Option<String>,

        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Delete {
        /// Routine id, unique id prefix or name.
        id: String,
    },
    Toggle {
        /// Routine id, unique id prefix or name.
        id: String,
        #[arg(long, action = clap::ArgAction::Set)]
        enabled: bool,
    },
    /// Read or update a job's private 64 KiB persistent scratchpad.
    Scratch {
        /// Routine id, unique id prefix or name.
        job_id: String,

        /// Replace scratchpad contents with this text (omit to read).
        #[arg(long)]
        set: Option<String>,
    },
}

/// Parses repeatable / comma-separated `--to` values.
pub fn parse_deliver_to(values: &[String]) -> Result<Vec<hespa_proto::DeliveryTarget>> {
    let mut out: Vec<hespa_proto::DeliveryTarget> = Vec::new();
    for value in values {
        for target in hespa_proto::DeliveryTarget::parse_list(value).map_err(anyhow::Error::msg)? {
            if !out.contains(&target) {
                out.push(target);
            }
        }
    }
    Ok(out)
}

/// Default job name for a reminder: the first words of its text.
pub fn reminder_job_name(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name: String = flat.chars().take(40).collect();
    if flat.chars().count() > 40 {
        name.push('…');
    }
    if name.is_empty() {
        "reminder".to_owned()
    } else {
        format!("remind: {name}")
    }
}

pub(super) fn job_tz_label(job: &hespa_proto::Job) -> String {
    match job.timezone.as_deref() {
        Some(tz) => tz.to_owned(),
        None if job.use_local_tz => "local".to_owned(),
        None => "UTC".to_owned(),
    }
}

pub(super) fn build_proto_job_action(
    action: CliJobAction,
    summarize: bool,
    campaign: Option<Uuid>,
    playbook: Option<String>,
    board: Option<String>,
    backup_dir: Option<PathBuf>,
    keep_last: Option<u32>,
) -> Result<ProtoJobAction> {
    match action {
        CliJobAction::BotPrompt => Ok(ProtoJobAction::BotPrompt),
        CliJobAction::Reminder => Ok(ProtoJobAction::Reminder),
        CliJobAction::Digest => Ok(ProtoJobAction::Digest { summarize }),
        CliJobAction::EvolveA => Ok(ProtoJobAction::EvolveLayerA),
        CliJobAction::EvolveB => {
            let campaign_id = campaign.ok_or_else(|| {
                anyhow::anyhow!("`--campaign <uuid>` is required for `--action evolve-b`")
            })?;
            Ok(ProtoJobAction::EvolveLayerB { campaign_id })
        }
        CliJobAction::Backup => Ok(ProtoJobAction::Backup {
            dest_dir: backup_dir.map(|p| p.to_string_lossy().into_owned()),
            keep_last,
        }),
        CliJobAction::PlaybookQueue => {
            let playbook = playbook
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("`--playbook <name>` is required for `--action playbook-queue`")
                })?;
            Ok(ProtoJobAction::PlaybookQueue { playbook })
        }
        CliJobAction::MemoryReview => Ok(ProtoJobAction::MemoryReview),
        CliJobAction::EpicReport => Ok(ProtoJobAction::EpicReport {
            board: board.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        }),
    }
}

pub(super) fn format_run_duration(duration_ms: Option<u64>) -> String {
    match duration_ms {
        None => "-".to_owned(),
        Some(ms) if ms < 1_000 => format!("{ms}ms"),
        Some(ms) if ms < 60_000 => format!("{:.1}s", ms as f64 / 1_000.0),
        Some(ms) => {
            let secs = ms / 1_000;
            format!("{}m{}s", secs / 60, secs % 60)
        }
    }
}

pub(super) fn format_job_run_row(run: &JobRun) -> String {
    let ts = run.started_at.format("%Y-%m-%d %H:%M:%S");
    let dur = format_run_duration(run.duration_ms);
    let summary = if run.summary.trim().is_empty() {
        "-"
    } else {
        run.summary.trim()
    };
    format!(
        "{ts} | {:<10} | {:<18} | {:>7} | {summary}",
        run.trigger,
        run.outcome.as_str(),
        dur
    )
}

pub(super) fn print_next_run(job: &hespa_proto::Job) {
    if let Some(next) = job.next_run_at {
        let local = next.with_timezone(&chrono::Local);
        println!(
            "Next run: {} ({})",
            local.format("%a %Y-%m-%d %H:%M %Z"),
            next.format("%Y-%m-%d %H:%M UTC")
        );
    }
}

pub(super) async fn first_bot(ws: &mut WsStream) -> Result<hespa_proto::Bot> {
    send_frame(ws, &ClientFrame::ListBots).await?;
    loop {
        match recv_frame(ws).await? {
            ServerFrame::Bots { bots } => {
                return bots
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("no bots configured; create one first"));
            }
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

/// A routine id, a unique id prefix (as `job list` and `ps` show it) or a routine name.
async fn resolve_job_id(ws: &mut crate::client::WsStream, reference: &str) -> Result<Uuid> {
    let reference = reference.trim();
    if let Ok(id) = Uuid::parse_str(reference) {
        return Ok(id);
    }
    send_frame(ws, &ClientFrame::ListJobs { bot_id: None }).await?;
    let jobs = loop {
        match recv_frame(ws).await? {
            ServerFrame::Jobs { jobs } => break jobs,
            ServerFrame::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    };
    let named: Vec<Uuid> = jobs
        .iter()
        .filter(|j| j.name == reference)
        .map(|j| j.id)
        .collect();
    match named.as_slice() {
        [one] => Ok(*one),
        [] => {
            let ids: Vec<Uuid> = jobs.iter().map(|j| j.id).collect();
            crate::commands_v04::resolve_id_prefix(reference, &ids, "routine")
        }
        _ => bail!(
            "{} routines are named `{reference}`; use the id",
            named.len()
        ),
    }
}

pub async fn run_job_command(url: &str, action: JobAction, json_output: bool) -> Result<()> {
    match &action {
        JobAction::Recipes => {
            return crate::catalog_cmd::run_job_recipes(url, json_output).await;
        }
        JobAction::FromRecipe { recipe, bot } => {
            return crate::catalog_cmd::run_job_from_recipe(url, recipe, bot, json_output).await;
        }
        _ => {}
    }
    let mut ws = connect_and_hello(url).await?;
    match action {
        JobAction::Recipes | JobAction::FromRecipe { .. } => {}
        JobAction::List { bot } => {
            let bot_id = if let Some(name) = bot {
                Some(find_bot_by_name(&mut ws, &name).await?.id)
            } else {
                None
            };
            send_frame(&mut ws, &ClientFrame::ListJobs { bot_id }).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::Jobs { jobs } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&jobs)?);
                        } else if jobs.is_empty() {
                            println!("No scheduled jobs.");
                        } else {
                            for j in jobs {
                                let state = if j.enabled { "on " } else { "off" };
                                let tz = job_tz_label(&j);
                                let to = if j.deliver_to.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        " to={}",
                                        hespa_proto::DeliveryTarget::join(&j.deliver_to)
                                            .replace(", ", ",")
                                    )
                                };
                                let next = j.next_run_at.map_or_else(
                                    || "-".to_owned(),
                                    |t| t.format("%Y-%m-%d %H:%M UTC").to_string(),
                                );
                                let pre = j.pre_check_cmd.as_deref().unwrap_or("-");
                                println!(
                                    "{} [{}] {:<10} {:<18} action={:<24} delivery={:<15} tz={:<5} spec={:<14} pre={:<14} next={}{to}",
                                    j.id,
                                    state,
                                    j.kind.as_str(),
                                    j.name,
                                    j.action.display_label(),
                                    j.delivery.as_str(),
                                    tz,
                                    j.spec,
                                    pre,
                                    next
                                );
                            }
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Create {
            bot,
            name,
            kind,
            spec,
            prompt,
            action,
            summarize,
            campaign,
            playbook,
            board,
            backup_dir,
            keep_last,
            delivery,
            deliver_to,
            timezone,
            utc,
            target,
            active_hours,
            idle_only,
            pre_check,
            quota_policy,
        } => {
            let proto_action = build_proto_job_action(
                action, summarize, campaign, playbook, board, backup_dir, keep_last,
            )?;
            if matches!(proto_action, ProtoJobAction::BotPrompt) && prompt.trim().is_empty() {
                bail!("`--prompt` is required for `--action bot-prompt`");
            }
            if matches!(proto_action, ProtoJobAction::Reminder) && prompt.trim().is_empty() {
                bail!("`--prompt` (the reminder text) is required for `--action reminder`");
            }
            let deliver_to = parse_deliver_to(&deliver_to)?;
            let bot_obj = find_bot_by_name(&mut ws, &bot).await?;
            send_frame(
                &mut ws,
                &ClientFrame::CreateJob {
                    spec: CreateJobSpec {
                        bot_id: bot_obj.id,
                        name,
                        kind: kind.into(),
                        spec,
                        prompt,
                        target: target.into(),
                        active_hours,
                        idle_only,
                        pre_check_cmd: pre_check,
                        quota_policy: quota_policy.into(),
                        action: proto_action,
                        delivery: delivery.into(),
                        use_local_tz: !utc,
                        timezone,
                        deliver_to,
                    },
                },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::JobUpdated { .. })
                })
                .await?
                {
                    ServerFrame::JobUpdated { job } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&job)?);
                        } else {
                            let tz = job_tz_label(&job);
                            println!(
                                "Created routine `{}` (id={}, kind={}, action={}, delivery={}, tz={})",
                                job.name,
                                job.id,
                                job.kind.as_str(),
                                job.action.display_label(),
                                job.delivery.as_str(),
                                tz
                            );
                            print_next_run(&job);
                            if let Some(secret) = job.webhook_secret {
                                println!(
                                    "Webhook endpoint: POST /hooks/{}  (Authorization: Bearer {secret})",
                                    job.id
                                );
                            }
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Update {
            job_id,
            name,
            kind,
            spec,
            prompt,
            active_hours,
            clear_active_hours,
            pre_check,
            clear_pre_check,
            delivery,
            deliver_to,
            clear_to,
            timezone,
            clear_timezone,
            enable,
            disable,
            utc,
            local_tz,
        } => {
            let job_id = resolve_job_id(&mut ws, &job_id).await?;
            let deliver_to = if clear_to {
                Some(Vec::new())
            } else if deliver_to.is_empty() {
                None
            } else {
                Some(parse_deliver_to(&deliver_to)?)
            };
            let update_spec = UpdateJobSpec {
                name,
                kind: kind.map(Into::into),
                spec,
                prompt,
                target: None,
                active_hours: if clear_active_hours {
                    Some(None)
                } else {
                    active_hours.map(Some)
                },
                idle_only: None,
                pre_check_cmd: if clear_pre_check {
                    Some(None)
                } else {
                    pre_check.map(Some)
                },
                quota_policy: None,
                action: None,
                delivery: delivery.map(Into::into),
                use_local_tz: if utc {
                    Some(false)
                } else if local_tz {
                    Some(true)
                } else {
                    None
                },
                timezone: if clear_timezone {
                    Some(None)
                } else {
                    timezone.map(Some)
                },
                deliver_to,
                enabled: if enable {
                    Some(true)
                } else if disable {
                    Some(false)
                } else {
                    None
                },
            };
            send_frame(
                &mut ws,
                &ClientFrame::UpdateJob {
                    job_id,
                    spec: update_spec,
                },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::JobUpdated { .. })
                })
                .await?
                {
                    ServerFrame::JobUpdated { job } if job.id == job_id => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&job)?);
                        } else {
                            let tz = job_tz_label(&job);
                            let state = if job.enabled { "enabled" } else { "paused" };
                            println!(
                                "Updated routine `{}` (id={}, {state}, action={}, delivery={}, tz={})",
                                job.name,
                                job.id,
                                job.action.display_label(),
                                job.delivery.as_str(),
                                tz
                            );
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Remind {
            when,
            text,
            deliver_to,
            bot,
            timezone,
            name,
        } => {
            let text = text.trim().to_owned();
            if text.is_empty() {
                bail!("the reminder text cannot be empty");
            }
            let deliver_to = parse_deliver_to(&deliver_to)?;
            let bot_obj = match bot {
                Some(name) => find_bot_by_name(&mut ws, &name).await?,
                None => first_bot(&mut ws).await?,
            };
            let name = name
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| reminder_job_name(&text));
            send_frame(
                &mut ws,
                &ClientFrame::CreateJob {
                    spec: CreateJobSpec {
                        bot_id: bot_obj.id,
                        name,
                        kind: hespa_proto::JobKind::At,
                        spec: when,
                        prompt: text,
                        target: hespa_proto::JobTarget::Thread,
                        active_hours: None,
                        idle_only: false,
                        pre_check_cmd: None,
                        quota_policy: hespa_proto::QuotaPolicy::Run,
                        action: ProtoJobAction::Reminder,
                        delivery: JobDelivery::InboxOnOutput,
                        use_local_tz: true,
                        timezone,
                        deliver_to,
                    },
                },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::JobUpdated { .. })
                })
                .await?
                {
                    ServerFrame::JobUpdated { job } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&job)?);
                        } else {
                            let to = if job.deliver_to.is_empty() {
                                "inbox".to_owned()
                            } else {
                                hespa_proto::DeliveryTarget::join(&job.deliver_to)
                            };
                            println!("Reminder `{}` (id={}) to {to}", job.name, job.id);
                            print_next_run(&job);
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Run { job_id } => {
            let job_id = resolve_job_id(&mut ws, &job_id).await?;
            send_frame(&mut ws, &ClientFrame::RunJobNow { job_id }).await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::JobRunUpdated { .. })
                })
                .await?
                {
                    ServerFrame::JobRunUpdated { run }
                        if run.job_id == job_id && run.outcome != JobRunOutcome::Running =>
                    {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&run)?);
                        } else {
                            println!("{}", format_job_run_row(&run));
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Runs { job_id, limit } => {
            let job_id = match job_id {
                Some(reference) => Some(resolve_job_id(&mut ws, &reference).await?),
                None => None,
            };
            send_frame(&mut ws, &ClientFrame::ListJobRuns { job_id, limit }).await?;
            loop {
                match recv_frame(&mut ws).await? {
                    ServerFrame::JobRuns { runs, .. } => {
                        if json_output {
                            println!("{}", serde_json::to_string_pretty(&runs)?);
                        } else if runs.is_empty() {
                            println!("No routine runs recorded.");
                        } else {
                            println!(
                                "time                | {:<10} | {:<18} | {:>7} | summary",
                                "trigger", "outcome", "dur"
                            );
                            for run in &runs {
                                println!("{}", format_job_run_row(run));
                            }
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Delete { id } => {
            let id = resolve_job_id(&mut ws, &id).await?;
            send_frame(&mut ws, &ClientFrame::DeleteJob { job_id: id }).await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::JobDeleted { .. })
                })
                .await?
                {
                    ServerFrame::JobDeleted { .. } => {
                        println!("Deleted job {id}.");
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Toggle { id, enabled } => {
            let id = resolve_job_id(&mut ws, &id).await?;
            send_frame(
                &mut ws,
                &ClientFrame::ToggleJob {
                    job_id: id,
                    enabled,
                },
            )
            .await?;
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::JobUpdated { .. })
                })
                .await?
                {
                    ServerFrame::JobUpdated { job } => {
                        println!(
                            "Job `{}` is now {}.",
                            job.name,
                            if job.enabled { "enabled" } else { "disabled" }
                        );
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
        JobAction::Scratch { job_id, set } => {
            let job_id = resolve_job_id(&mut ws, &job_id).await?;
            if let Some(scratch) = set {
                send_frame(&mut ws, &ClientFrame::UpdateJobScratch { job_id, scratch }).await?;
            } else {
                send_frame(&mut ws, &ClientFrame::GetJobScratch { job_id }).await?;
            }
            loop {
                match crate::client::recv_matching(&mut ws, |f| {
                    matches!(f, ServerFrame::JobScratch { .. })
                })
                .await?
                {
                    ServerFrame::JobScratch {
                        job_id: resp_id,
                        scratch,
                    } if resp_id == job_id => {
                        if scratch.is_empty() {
                            println!("(empty scratchpad for job {job_id})");
                        } else {
                            println!("{scratch}");
                        }
                        break;
                    }
                    ServerFrame::Error { message, .. } => bail!("{message}"),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
