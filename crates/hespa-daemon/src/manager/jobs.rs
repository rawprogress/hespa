use super::*;

use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use tracing::warn;
use uuid::Uuid;

use crate::db::DbError;
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};
use crate::shell_exec::{CommandOrigin, ShellExec};

impl SessionManager {
    pub fn list_jobs(&self, bot_id: Option<Uuid>) -> Result<Vec<Job>, ManagerError> {
        Ok(self.store.list_jobs(bot_id)?)
    }

    pub fn get_job(&self, job_id: Uuid) -> Result<Job, ManagerError> {
        Ok(self.store.get_job(job_id)?)
    }

    pub fn create_job(&self, spec: &CreateJobSpec) -> Result<Job, ManagerError> {
        let job = self.store.create_job(spec)?;
        let _ = self.tx.send(DaemonBroadcast::JobUpdated(job.clone()));
        Ok(job)
    }

    /// Creates a job from an agent's MCP call, recording `session_id` as the author of its
    /// `pre_check_cmd` so the command is refused on the host once that session is tainted.
    pub fn create_job_from_agent(
        &self,
        spec: &CreateJobSpec,
        session_id: Uuid,
    ) -> Result<Job, ManagerError> {
        let job = self.store.create_job_with_origin(spec, Some(session_id))?;
        let _ = self.tx.send(DaemonBroadcast::JobUpdated(job.clone()));
        Ok(job)
    }

    pub fn update_job(&self, job_id: Uuid, spec: &UpdateJobSpec) -> Result<Job, ManagerError> {
        let existing = self.store.get_job(job_id)?;
        if let Some(ref name) = spec.name
            && name.trim().is_empty()
        {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "job name cannot be empty".to_owned(),
            )));
        }
        if let Some(Some(ref ah)) = spec.active_hours
            && !ah.trim().is_empty()
        {
            crate::scheduler::parse_active_hours(ah)
                .map_err(|e| ManagerError::Db(DbError::InvalidSchedule(e)))?;
        }
        let now = Utc::now();
        let eff_kind = spec.kind.unwrap_or(existing.kind);
        crate::watch::validate_watch_action(
            eff_kind,
            spec.action.as_ref().unwrap_or(&existing.action),
        )
        .map_err(|e| ManagerError::Db(DbError::InvalidInput(e)))?;
        let eff_use_local_tz = spec.use_local_tz.unwrap_or(existing.use_local_tz);
        let eff_timezone = match &spec.timezone {
            Some(inner) => crate::when::normalize_timezone(inner.as_deref())
                .map_err(|e| ManagerError::Db(DbError::InvalidInput(e)))?,
            None => existing.timezone.clone(),
        };
        let zone = crate::when::JobZone::for_job(eff_timezone.as_deref(), eff_use_local_tz)
            .map_err(|e| ManagerError::Db(DbError::InvalidInput(e)))?;
        let mut spec = spec.clone();
        if let Some(raw) = spec.spec.as_deref() {
            spec.spec = Some(crate::db::normalize_schedule_spec(
                eff_kind, raw, now, &zone,
            )?);
        }
        let eff_spec = spec.spec.as_deref().unwrap_or(&existing.spec);
        let next_run_at =
            crate::scheduler::compute_next_run_in_zone(eff_kind, eff_spec, &zone, now)
                .map_err(|e| ManagerError::Db(DbError::InvalidSchedule(e)))?;

        let job = self.store.update_job(job_id, &spec, next_run_at)?;
        let _ = self.tx.send(DaemonBroadcast::JobUpdated(job.clone()));
        Ok(job)
    }

    pub fn list_job_runs(
        &self,
        job_id: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<JobRun>, ManagerError> {
        Ok(self.store.list_job_runs(job_id, limit)?)
    }

    pub fn start_job_run(
        &self,
        job: &Job,
        trigger: &str,
        session_id: Option<Uuid>,
    ) -> Result<JobRun, ManagerError> {
        let run = JobRun {
            id: Uuid::new_v4(),
            job_id: job.id,
            bot_id: job.bot_id,
            trigger: trigger.to_owned(),
            outcome: JobRunOutcome::Running,
            session_id,
            summary: String::new(),
            started_at: Utc::now(),
            finished_at: None,
            duration_ms: None,
        };
        self.store.insert_job_run(&run)?;
        let _ = self.tx.send(DaemonBroadcast::JobRunUpdated(run.clone()));
        Ok(run)
    }

    pub fn record_skipped_job_run(
        &self,
        job: &Job,
        trigger: &str,
        outcome: JobRunOutcome,
        summary: &str,
    ) -> Result<JobRun, ManagerError> {
        let now = Utc::now();
        let run = JobRun {
            id: Uuid::new_v4(),
            job_id: job.id,
            bot_id: job.bot_id,
            trigger: trigger.to_owned(),
            outcome,
            session_id: None,
            summary: summary.trim().to_owned(),
            started_at: now,
            finished_at: Some(now),
            duration_ms: Some(0),
        };
        self.store.insert_job_run(&run)?;
        let _ = self.tx.send(DaemonBroadcast::JobRunUpdated(run.clone()));
        Ok(run)
    }

    pub fn finish_job_run(
        &self,
        run_id: Uuid,
        outcome: JobRunOutcome,
        session_id: Option<Uuid>,
        summary: &str,
        duration_ms: u64,
    ) -> Result<JobRun, ManagerError> {
        let run = self
            .store
            .finish_job_run(run_id, outcome, session_id, summary, duration_ms)?;
        let _ = self.tx.send(DaemonBroadcast::JobRunUpdated(run.clone()));
        Ok(run)
    }

    /// Delivers a finished routine's output: the `delivery` policy decides whether, the
    /// job's `deliver_to` decides where (see [`crate::delivery::plan_delivery`]).
    pub(crate) fn deliver_job_run_output(
        &self,
        ctx: &JobOutputCtx<'_>,
        outcome: JobRunOutcome,
        summary: &str,
    ) {
        let job = ctx.job_id.and_then(|id| self.store.get_job(id).ok());
        let deliver_to = job
            .as_ref()
            .map(|j| j.deliver_to.clone())
            .unwrap_or_default();
        let trimmed = summary.trim();
        let plan = crate::delivery::plan_delivery(ctx.delivery, &deliver_to, outcome, trimmed);
        if plan.is_empty() {
            return;
        }
        let title = if job
            .as_ref()
            .is_some_and(|j| matches!(j.action, JobAction::Reminder))
        {
            "Reminder".to_owned()
        } else {
            format!("Routine: {}", ctx.job_name)
        };
        let body = if trimmed.is_empty() {
            format!("Completed with outcome: {}", outcome.as_str())
        } else {
            trimmed.to_owned()
        };
        match plan.inbox {
            Some(true) => {
                let _ = self.add_postfach_trusting(
                    ctx.bot_id,
                    ctx.session_id,
                    &title,
                    &body,
                    hespa_proto::NotifyKind::Inbox,
                    ctx.untrusted,
                );
            }
            Some(false) => {
                let _ = self.record_postfach_quietly_trusting(
                    ctx.bot_id,
                    ctx.session_id,
                    &title,
                    &body,
                    ctx.untrusted,
                );
            }
            None => {}
        }
        if plan.ntfy {
            let mut notification =
                Notification::new(hespa_proto::NotifyKind::Inbox, title.clone(), body.clone());
            if let Some(sid) = ctx.session_id {
                notification = notification.session(sid);
            }
            self.notifier.send_ntfy_only(notification);
        }
        for (channel, chat) in plan.channels {
            let _ = self.tx.send(DaemonBroadcast::ChannelDelivery(Box::new(
                hespa_proto::ChannelDelivery {
                    id: Uuid::new_v4(),
                    channel,
                    chat,
                    bot_id: ctx.bot_id,
                    session_id: ctx.session_id,
                    title: title.clone(),
                    text: body.clone(),
                    created_at: Utc::now(),
                    files: Vec::new(),
                },
            )));
        }
    }

    /// Archives the fresh thread of a job run that ended with `nothing_to_do`
    /// (`[jobs] archive_nothing_to_do`, default on). Main sessions are never archived.
    pub(crate) fn archive_quiet_job_thread(&self, session_id: Uuid) {
        if !self.archive_nothing_to_do.load(Ordering::SeqCst) {
            return;
        }
        let Ok(session) = self.store.get_session(session_id) else {
            return;
        };
        if session.kind != SessionKind::Thread || session.archived {
            return;
        }
        match self.archive_session(session_id, true) {
            Ok(_) => debug!(%session_id, "archived quiet job thread (nothing_to_do)"),
            Err(err) => warn!(%session_id, error = %err, "failed archiving quiet job thread"),
        }
    }
}

impl SessionManager {
    pub fn set_jobs_config(&self, cfg: &hespa_proto::JobsConfig) {
        self.archive_nothing_to_do
            .store(cfg.archive_nothing_to_do, Ordering::SeqCst);
    }

    /// Marks the active `BotPrompt` routine turn on `session_id` as `NothingToDo`
    /// (called when the bot invokes the `nothing_to_do` MCP tool).
    pub async fn mark_active_job_run_nothing_to_do(&self, session_id: Uuid, reason: &str) {
        let update_info = {
            let mut guard = self.active_job_runs.lock().await;
            guard.get_mut(&session_id).map(|active| {
                active.nothing_to_do = true;
                active.nothing_to_do_reason = Some(reason.to_owned());
                (
                    active.run_id,
                    u64::try_from(active.started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
                )
            })
        };
        if let Some((run_id, duration_ms)) = update_info {
            let _ = self.finish_job_run(
                run_id,
                JobRunOutcome::NothingToDo,
                Some(session_id),
                reason,
                duration_ms,
            );
        }
    }

    /// Records a `thread_done` summary on an active `BotPrompt` routine turn and returns
    /// `(job_id, job_name, delivery)` of that run (`None` if `session_id` is not running a
    /// routine).
    pub async fn on_active_job_run_thread_done(
        &self,
        session_id: Uuid,
        summary: &str,
    ) -> Option<(Option<Uuid>, String, JobDelivery)> {
        let mut guard = self.active_job_runs.lock().await;
        guard.get_mut(&session_id).map(|active| {
            active.thread_done_summary = Some(summary.to_owned());
            (active.job_id, active.job_name.clone(), active.delivery)
        })
    }

    /// Where daemon-side shell commands for `bot_id` run: inside the bot's container
    /// sandbox (same image and network policy as its engine) or on the host.
    ///
    /// Fails closed when the bot's sandbox configuration cannot be read.
    pub async fn shell_exec_for_bot(&self, bot_id: Uuid) -> Result<ShellExec, ManagerError> {
        let bot = self.store.get_bot(bot_id)?;
        let bot_sandbox = self.store.get_bot_sandbox(bot_id)?;
        let default_image = self.default_sandbox_image().await;
        Ok(ShellExec::from_sandbox(SandboxSpec {
            mode: bot_sandbox.mode,
            image: bot_sandbox.image.or(default_image),
            network_none: bot_sandbox.network_none,
        })
        .with_host_unrestricted(bot.permissions == hespa_proto::PermissionMode::BypassPermissions))
    }

    /// Runs `job`'s `pre_check_cmd` in the bot workspace (sandboxed when the bot is).
    ///
    /// A pre-check written by an agent (MCP `schedule_create`) is refused in every mode once
    /// the authoring session carries the untrusted taint.
    pub async fn run_job_pre_check(
        &self,
        job: &Job,
        cmd: &str,
    ) -> crate::scheduler::PreCheckOutcome {
        use crate::scheduler::PreCheckOutcome;
        let exec = match self.shell_exec_for_bot(job.bot_id).await {
            Ok(exec) => exec,
            Err(err) => {
                return PreCheckOutcome::Refused(format!(
                    "pre_check_cmd not run: bot sandbox configuration unavailable ({err})"
                ));
            }
        };
        let (origin, tainted) = match self.store.job_pre_check_origin(job.id) {
            Ok(Some(session_id)) => (
                CommandOrigin::Agent,
                self.is_session_untrusted(session_id).await,
            ),
            Ok(None) => (CommandOrigin::Operator, false),
            // Unknown provenance: treat as agent-authored and tainted (fail closed).
            Err(_) => (CommandOrigin::Agent, true),
        };
        if let Err(reason) =
            exec.authorize_persistent(origin, tainted, &format!("pre_check_cmd `{cmd}`"))
        {
            return PreCheckOutcome::Refused(reason);
        }
        let workspace = self
            .get_bot(job.bot_id)
            .map(|b| PathBuf::from(b.workspace_path))
            .unwrap_or_else(|_| PathBuf::from("."));
        crate::scheduler::run_pre_check(&exec, &workspace, cmd).await
    }

    /// Manually triggers any configured Job / Routine immediately (`trigger = "manual"`).
    ///
    /// Manual `RunJobNow` intentionally bypasses scheduled guards (`active_hours`, `idle_only`,
    /// `quota_policy`) and never skips on `pre_check_cmd` so clicking "Run Now" always executes
    /// and tests the routine directly (for `BotPrompt` jobs with a `pre_check_cmd`, any command
    /// output is still captured as non-skipping diagnostic context). Preserves `next_run_at`
    /// while updating `last_run_at`.
    pub async fn run_job_now(self: &Arc<Self>, job_id: Uuid) -> Result<JobRun, ManagerError> {
        let job = self.store.get_job(job_id)?;
        let now = Utc::now();
        let _ = self.mark_job_ran(job.id, now, job.next_run_at);

        // Feed / calendar watches poll now instead of running the bare prompt.
        if crate::watch::is_watch_kind(job.kind) {
            return crate::watch::run_watch_job_now(self, &job, now)
                .await
                .ok_or_else(|| {
                    ManagerError::Watch(format!(
                        "{} `{}`: poll produced no run (see daemon log)",
                        job.kind.as_str(),
                        job.name
                    ))
                });
        }

        let pre_check_context = if matches!(job.action, JobAction::BotPrompt)
            && let Some(ref cmd) = job.pre_check_cmd
        {
            match self.run_job_pre_check(&job, cmd).await {
                crate::scheduler::PreCheckOutcome::Trigger(output) => Some(output),
                crate::scheduler::PreCheckOutcome::Skip => None,
                crate::scheduler::PreCheckOutcome::Refused(reason) => {
                    self.record_audit(Some(job.bot_id), None, "pre_check_refused", &reason);
                    return Err(ManagerError::CommandRefused(reason));
                }
            }
        } else {
            None
        };

        self.execute_job_action(&job, "manual", pre_check_context, None, false)
            .await
    }
}

impl SessionManager {
    pub fn get_job_scratch(&self, job_id: Uuid) -> Result<String, ManagerError> {
        Ok(self.store.get_job_scratch(job_id)?)
    }

    pub fn update_job_scratch(&self, job_id: Uuid, scratch: &str) -> Result<String, ManagerError> {
        let saved = self.store.update_job_scratch(job_id, scratch)?;
        let _ = self.tx.send(DaemonBroadcast::JobScratch {
            job_id,
            scratch: saved.clone(),
        });
        Ok(saved)
    }
}
