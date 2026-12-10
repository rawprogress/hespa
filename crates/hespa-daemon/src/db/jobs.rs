//! Proactive jobs, Postfach alerts, and Shared User Core (`USER.md`) proposals.

use std::fs;

use chrono::{DateTime, Utc};
use hespa_proto::{
    CreateJobSpec, Job, JobAction, JobDelivery, JobKind, JobRun, JobRunOutcome, JobTarget,
    PostfachItem, ProposalStatus, QuotaPolicy, UpdateJobSpec, UserCoreProposal,
};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{
    DbError, Store, USER_CORE_MAX_BYTES, constant_time_eq, parse_opt_rfc3339, parse_rfc3339_or_now,
};

const MAX_JOB_RUNS_PER_JOB: i64 = 100;

const JOB_SELECT_COLUMNS: &str = "id, bot_id, name, kind, spec, prompt, target, active_hours, idle_only, pre_check_cmd, quota_policy, action_json, delivery, use_local_tz, enabled, webhook_secret, next_run_at, last_run_at, created_at, timezone, deliver_to";

pub(super) const JOB_RUN_SELECT_COLUMNS: &str = "id, job_id, bot_id, trigger, outcome, session_id, summary, started_at, finished_at, duration_ms";

impl Store {
    // =========================================================================
    // Jobs (Cron, Every, At, Heartbeat, Webhook, FileWatch)
    // =========================================================================

    pub fn list_jobs(&self, bot_id: Option<Uuid>) -> Result<Vec<Job>, DbError> {
        let conn = self.lock_conn();
        let mut jobs = Vec::new();
        if let Some(bid) = bot_id {
            let mut stmt = conn.prepare(&format!(
                "SELECT {JOB_SELECT_COLUMNS} FROM jobs WHERE bot_id = ?1 ORDER BY created_at DESC"
            ))?;
            let rows = stmt.query_map(params![bid.to_string()], row_to_job)?;
            for row in rows {
                jobs.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(&format!(
                "SELECT {JOB_SELECT_COLUMNS} FROM jobs ORDER BY created_at DESC"
            ))?;
            let rows = stmt.query_map([], row_to_job)?;
            for row in rows {
                jobs.push(row?);
            }
        }
        Ok(jobs)
    }

    pub fn get_job(&self, job_id: Uuid) -> Result<Job, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            &format!("SELECT {JOB_SELECT_COLUMNS} FROM jobs WHERE id = ?1"),
            params![job_id.to_string()],
            row_to_job,
        )
        .optional()?
        .ok_or(DbError::JobNotFound(job_id))
    }

    /// Creates an operator-authored job (CLI, TUI, Web).
    pub fn create_job(&self, spec: &CreateJobSpec) -> Result<Job, DbError> {
        self.create_job_with_origin(spec, None)
    }

    /// Creates a job, recording the agent session that authored its `pre_check_cmd`
    /// (`None` = operator).
    pub fn create_job_with_origin(
        &self,
        spec: &CreateJobSpec,
        pre_check_origin_session: Option<Uuid>,
    ) -> Result<Job, DbError> {
        // Verify bot exists.
        let _ = self.get_bot(spec.bot_id)?;

        let name = spec.name.trim();
        if name.is_empty() {
            return Err(DbError::InvalidInput("job name cannot be empty".to_owned()));
        }
        if let Some(ref ah) = spec.active_hours
            && !ah.trim().is_empty()
        {
            crate::scheduler::parse_active_hours(ah).map_err(DbError::InvalidSchedule)?;
        }
        crate::watch::validate_watch_action(spec.kind, &spec.action)
            .map_err(DbError::InvalidInput)?;
        if let JobAction::PlaybookQueue { ref playbook } = spec.action
            && playbook.trim().is_empty()
        {
            return Err(DbError::InvalidInput(
                "playbook_queue action requires a non-empty playbook name".to_owned(),
            ));
        }

        let now = Utc::now();
        let timezone = crate::when::normalize_timezone(spec.timezone.as_deref())
            .map_err(DbError::InvalidInput)?;
        let zone = crate::when::JobZone::for_job(timezone.as_deref(), spec.use_local_tz)
            .map_err(DbError::InvalidInput)?;
        let schedule_spec = normalize_schedule_spec(spec.kind, &spec.spec, now, &zone)?;
        validate_action_prompt(&spec.action, &spec.prompt)?;
        let next_run_at =
            crate::scheduler::compute_next_run_in_zone(spec.kind, &schedule_spec, &zone, now)
                .map_err(DbError::InvalidSchedule)?;

        let webhook_secret = if spec.kind == JobKind::Webhook {
            Some(format!(
                "whk_{}{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ))
        } else {
            None
        };

        let active_hours = spec
            .active_hours
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let pre_check_cmd = spec
            .pre_check_cmd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let action_json = serde_json::to_string(&spec.action)?;

        let job = Job {
            id: Uuid::new_v4(),
            bot_id: spec.bot_id,
            name: name.to_owned(),
            kind: spec.kind,
            spec: schedule_spec,
            prompt: spec.prompt.clone(),
            target: spec.target,
            active_hours,
            idle_only: spec.idle_only,
            pre_check_cmd,
            quota_policy: spec.quota_policy,
            action: spec.action.clone(),
            delivery: spec.delivery,
            use_local_tz: spec.use_local_tz,
            timezone,
            deliver_to: spec.deliver_to.clone(),
            enabled: true,
            webhook_secret,
            next_run_at,
            last_run_at: None,
            created_at: now,
        };

        let pre_check_origin = job
            .pre_check_cmd
            .as_ref()
            .and(pre_check_origin_session)
            .map(|id| id.to_string());
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO jobs (id, bot_id, name, kind, spec, prompt, target, active_hours, idle_only, pre_check_cmd, quota_policy, action_json, delivery, use_local_tz, enabled, webhook_secret, next_run_at, last_run_at, created_at, pre_check_origin_session, timezone, deliver_to)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
            params![
                job.id.to_string(),
                job.bot_id.to_string(),
                job.name,
                job.kind.as_str(),
                job.spec,
                job.prompt,
                job.target.as_str(),
                job.active_hours,
                i64::from(job.idle_only),
                job.pre_check_cmd,
                job.quota_policy.as_str(),
                action_json,
                job.delivery.as_str(),
                i64::from(job.use_local_tz),
                i64::from(job.enabled),
                job.webhook_secret,
                job.next_run_at.map(|dt| dt.to_rfc3339()),
                job.last_run_at.map(|dt| dt.to_rfc3339()),
                job.created_at.to_rfc3339(),
                pre_check_origin,
                job.timezone,
                serde_json::to_string(&job.deliver_to)?,
            ],
        )?;
        Ok(job)
    }

    pub fn update_job(
        &self,
        job_id: Uuid,
        spec: &UpdateJobSpec,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<Job, DbError> {
        let existing = self.get_job(job_id)?;

        let name = match spec.name.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(DbError::InvalidInput("job name cannot be empty".to_owned()));
                }
                trimmed.to_owned()
            }
            None => existing.name,
        };

        let kind = spec.kind.unwrap_or(existing.kind);
        let schedule_spec = spec
            .spec
            .as_deref()
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or(existing.spec);
        let prompt = spec.prompt.clone().unwrap_or(existing.prompt);
        let target = spec.target.unwrap_or(existing.target);

        let active_hours = match &spec.active_hours {
            Some(inner) => {
                let normalized = inner
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if let Some(ref ah) = normalized {
                    crate::scheduler::parse_active_hours(ah).map_err(DbError::InvalidSchedule)?;
                }
                normalized
            }
            None => existing.active_hours,
        };

        let idle_only = spec.idle_only.unwrap_or(existing.idle_only);

        let pre_check_cmd = match &spec.pre_check_cmd {
            Some(inner) => inner
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            None => existing.pre_check_cmd,
        };

        let quota_policy = spec.quota_policy.unwrap_or(existing.quota_policy);
        let action = spec.action.clone().unwrap_or(existing.action);
        if let JobAction::PlaybookQueue { ref playbook } = action
            && playbook.trim().is_empty()
        {
            return Err(DbError::InvalidInput(
                "playbook_queue action requires a non-empty playbook name".to_owned(),
            ));
        }
        let action_json = serde_json::to_string(&action)?;
        let delivery = spec.delivery.unwrap_or(existing.delivery);
        let use_local_tz = spec.use_local_tz.unwrap_or(existing.use_local_tz);
        let timezone = match &spec.timezone {
            Some(inner) => {
                crate::when::normalize_timezone(inner.as_deref()).map_err(DbError::InvalidInput)?
            }
            None => existing.timezone,
        };
        let deliver_to = spec.deliver_to.clone().unwrap_or(existing.deliver_to);
        validate_action_prompt(&action, &prompt)?;
        let enabled = spec.enabled.unwrap_or(existing.enabled);

        let webhook_secret = if kind == JobKind::Webhook {
            existing.webhook_secret.or_else(|| {
                Some(format!(
                    "whk_{}{}",
                    Uuid::new_v4().simple(),
                    Uuid::new_v4().simple()
                ))
            })
        } else {
            None
        };

        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE jobs
             SET name = ?1,
                 kind = ?2,
                 spec = ?3,
                 prompt = ?4,
                 target = ?5,
                 active_hours = ?6,
                 idle_only = ?7,
                 pre_check_cmd = ?8,
                 quota_policy = ?9,
                 action_json = ?10,
                 delivery = ?11,
                 use_local_tz = ?12,
                 enabled = ?13,
                 webhook_secret = ?14,
                 next_run_at = ?15,
                 timezone = ?17,
                 deliver_to = ?18
             WHERE id = ?16",
            params![
                name,
                kind.as_str(),
                schedule_spec,
                prompt,
                target.as_str(),
                active_hours,
                i64::from(idle_only),
                pre_check_cmd,
                quota_policy.as_str(),
                action_json,
                delivery.as_str(),
                i64::from(use_local_tz),
                i64::from(enabled),
                webhook_secret,
                next_run_at.map(|dt| dt.to_rfc3339()),
                job_id.to_string(),
                timezone,
                serde_json::to_string(&deliver_to)?,
            ],
        )?;
        if affected > 0 && spec.pre_check_cmd.is_some() {
            // `update_job` is operator-only: a pre-check (re)set here is operator-authored.
            conn.execute(
                "UPDATE jobs SET pre_check_origin_session = NULL WHERE id = ?1",
                params![job_id.to_string()],
            )?;
        }
        drop(conn);
        if affected == 0 {
            return Err(DbError::JobNotFound(job_id));
        }
        self.get_job(job_id)
    }

    /// The agent session that authored `job_id`'s `pre_check_cmd`, or `None` when the
    /// operator set it.
    pub fn job_pre_check_origin(&self, job_id: Uuid) -> Result<Option<Uuid>, DbError> {
        let conn = self.lock_conn();
        let raw: Option<Option<String>> = conn
            .query_row(
                "SELECT pre_check_origin_session FROM jobs WHERE id = ?1",
                params![job_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Err(DbError::JobNotFound(job_id));
        };
        Ok(raw.and_then(|s| Uuid::parse_str(&s).ok()))
    }

    pub fn delete_job(&self, job_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM jobs WHERE id = ?1",
            params![job_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::JobNotFound(job_id));
        }
        Ok(())
    }

    pub fn toggle_job(&self, job_id: Uuid, enabled: bool) -> Result<Job, DbError> {
        let existing = self.get_job(job_id)?;
        let now = Utc::now();
        let next_run_at = if enabled {
            if existing.next_run_at.is_none_or(|t| t <= now) {
                crate::scheduler::next_run_for(&existing, now).unwrap_or(existing.next_run_at)
            } else {
                existing.next_run_at
            }
        } else {
            existing.next_run_at
        };

        let conn = self.lock_conn();
        conn.execute(
            "UPDATE jobs SET enabled = ?1, next_run_at = ?2 WHERE id = ?3",
            params![
                i64::from(enabled),
                next_run_at.map(|dt| dt.to_rfc3339()),
                job_id.to_string(),
            ],
        )?;
        drop(conn);
        self.get_job(job_id)
    }

    /// Returns all enabled jobs whose `next_run_at <= now`.
    pub fn due_jobs(&self, now: DateTime<Utc>) -> Result<Vec<Job>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {JOB_SELECT_COLUMNS}
             FROM jobs WHERE enabled = 1 AND next_run_at IS NOT NULL
             ORDER BY next_run_at ASC"
        ))?;
        let rows = stmt.query_map([], row_to_job)?;
        let mut due = Vec::new();
        for row in rows {
            let job = row?;
            if let Some(next_at) = job.next_run_at
                && next_at <= now
            {
                due.push(job);
            }
        }
        Ok(due)
    }

    /// Returns all enabled `FileWatch` jobs.
    pub fn list_enabled_file_watch_jobs(&self) -> Result<Vec<Job>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {JOB_SELECT_COLUMNS}
             FROM jobs WHERE enabled = 1 AND kind = 'file_watch'
             ORDER BY created_at ASC"
        ))?;
        let rows = stmt.query_map([], row_to_job)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn mark_job_ran(
        &self,
        job_id: Uuid,
        ran_at: DateTime<Utc>,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<Job, DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE jobs SET last_run_at = ?1, next_run_at = ?2 WHERE id = ?3",
            params![
                ran_at.to_rfc3339(),
                next_run_at.map(|dt| dt.to_rfc3339()),
                job_id.to_string(),
            ],
        )?;
        drop(conn);
        if affected == 0 {
            return Err(DbError::JobNotFound(job_id));
        }
        self.get_job(job_id)
    }

    pub fn get_job_by_webhook(&self, job_id: Uuid, secret: &str) -> Result<Option<Job>, DbError> {
        let conn = self.lock_conn();
        let job = conn
            .query_row(
                &format!(
                    "SELECT {JOB_SELECT_COLUMNS}
                     FROM jobs WHERE id = ?1 AND kind = 'webhook' AND enabled = 1"
                ),
                params![job_id.to_string()],
                row_to_job,
            )
            .optional()?;
        match job {
            Some(j)
                if j.webhook_secret.as_deref().is_some_and(|expected| {
                    constant_time_eq(expected.as_bytes(), secret.as_bytes())
                }) =>
            {
                Ok(Some(j))
            }
            _ => Ok(None),
        }
    }

    // =========================================================================
    // Job Run History (automatically pruned to 100 runs per job)
    // =========================================================================

    pub fn insert_job_run(&self, run: &JobRun) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let duration_i64 = run
            .duration_ms
            .map(|ms| i64::try_from(ms).unwrap_or(i64::MAX));
        conn.execute(
            "INSERT INTO job_runs (id, job_id, bot_id, trigger, outcome, session_id, summary, started_at, finished_at, duration_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                run.id.to_string(),
                run.job_id.to_string(),
                run.bot_id.to_string(),
                run.trigger,
                run.outcome.as_str(),
                run.session_id.map(|u| u.to_string()),
                run.summary,
                run.started_at.to_rfc3339(),
                run.finished_at.map(|dt| dt.to_rfc3339()),
                duration_i64,
            ],
        )?;
        // Prune older runs beyond 100 per job so the DB never bloats.
        conn.execute(
            "DELETE FROM job_runs
             WHERE job_id = ?1
               AND id NOT IN (
                   SELECT id FROM job_runs
                   WHERE job_id = ?1
                   ORDER BY started_at DESC, rowid DESC
                   LIMIT ?2
               )",
            params![run.job_id.to_string(), MAX_JOB_RUNS_PER_JOB],
        )?;
        Ok(())
    }

    pub fn finish_job_run(
        &self,
        run_id: Uuid,
        outcome: JobRunOutcome,
        session_id: Option<Uuid>,
        summary: &str,
        duration_ms: u64,
    ) -> Result<JobRun, DbError> {
        let finished_at = Utc::now();
        let duration_i64 = i64::try_from(duration_ms).unwrap_or(i64::MAX);
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE job_runs
             SET outcome = ?1,
                 session_id = COALESCE(?2, session_id),
                 summary = ?3,
                 finished_at = ?4,
                 duration_ms = ?5
             WHERE id = ?6",
            params![
                outcome.as_str(),
                session_id.map(|u| u.to_string()),
                summary.trim(),
                finished_at.to_rfc3339(),
                duration_i64,
                run_id.to_string(),
            ],
        )?;
        if affected == 0 {
            return Err(DbError::JobRunNotFound(run_id));
        }
        conn.query_row(
            &format!("SELECT {JOB_RUN_SELECT_COLUMNS} FROM job_runs WHERE id = ?1"),
            params![run_id.to_string()],
            row_to_job_run,
        )
        .optional()?
        .ok_or(DbError::JobRunNotFound(run_id))
    }

    /// Fails every job run still `running` from a previous daemon process (it crashed or
    /// was killed mid-run, so no turn will ever finish it). Call once on boot, before
    /// any new run starts. Runs in `keep` (parked on a rate limit, resumed later) stay
    /// open. Returns the runs that were closed.
    pub fn fail_orphaned_job_runs(
        &self,
        summary: &str,
        keep: &[Uuid],
    ) -> Result<Vec<JobRun>, DbError> {
        let now = Utc::now();
        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        let orphaned: Vec<(String, String)> = {
            let mut stmt =
                tx.prepare("SELECT id, started_at FROM job_runs WHERE outcome = 'running'")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let all: Vec<(String, String)> = rows.collect::<Result<_, _>>()?;
            let keep: Vec<String> = keep.iter().map(Uuid::to_string).collect();
            all.into_iter()
                .filter(|(id, _)| !keep.contains(id))
                .collect()
        };
        for (id, started_at) in &orphaned {
            let duration_ms = DateTime::parse_from_rfc3339(started_at)
                .map(|started| {
                    (now - started.with_timezone(&Utc))
                        .num_milliseconds()
                        .max(0)
                })
                .ok();
            tx.execute(
                "UPDATE job_runs
                 SET outcome = ?1,
                     summary = CASE WHEN summary = '' THEN ?2 ELSE summary || char(10) || ?2 END,
                     finished_at = ?3,
                     duration_ms = ?4
                 WHERE id = ?5 AND outcome = 'running'",
                params![
                    JobRunOutcome::Failed.as_str(),
                    summary,
                    now.to_rfc3339(),
                    duration_ms,
                    id,
                ],
            )?;
        }
        tx.commit()?;
        let mut runs = Vec::with_capacity(orphaned.len());
        for (id, _) in orphaned {
            if let Some(run) = conn
                .query_row(
                    &format!("SELECT {JOB_RUN_SELECT_COLUMNS} FROM job_runs WHERE id = ?1"),
                    params![id],
                    row_to_job_run,
                )
                .optional()?
            {
                runs.push(run);
            }
        }
        Ok(runs)
    }

    pub fn list_job_runs(
        &self,
        job_id: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<JobRun>, DbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let capped = i64::try_from(limit.min(500)).unwrap_or(500);
        let conn = self.lock_conn();
        let mut runs = Vec::new();
        if let Some(jid) = job_id {
            let mut stmt = conn.prepare(&format!(
                "SELECT {JOB_RUN_SELECT_COLUMNS}
                 FROM job_runs
                 WHERE job_id = ?1
                 ORDER BY started_at DESC, rowid DESC
                 LIMIT ?2"
            ))?;
            let rows = stmt.query_map(params![jid.to_string(), capped], row_to_job_run)?;
            for row in rows {
                runs.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(&format!(
                "SELECT {JOB_RUN_SELECT_COLUMNS}
                 FROM job_runs
                 ORDER BY started_at DESC, rowid DESC
                 LIMIT ?1"
            ))?;
            let rows = stmt.query_map(params![capped], row_to_job_run)?;
            for row in rows {
                runs.push(row?);
            }
        }
        Ok(runs)
    }

    // =========================================================================
    // Postfach
    // =========================================================================

    pub fn list_postfach(&self, unread_only: bool) -> Result<Vec<PostfachItem>, DbError> {
        let conn = self.lock_conn();
        let sql = if unread_only {
            "SELECT id, bot_id, session_id, title, summary, read, created_at, untrusted
             FROM postfach WHERE read = 0 ORDER BY created_at DESC"
        } else {
            "SELECT id, bot_id, session_id, title, summary, read, created_at, untrusted
             FROM postfach ORDER BY created_at DESC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_postfach)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    pub fn add_postfach(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        title: &str,
        summary: &str,
    ) -> Result<PostfachItem, DbError> {
        self.add_postfach_with_trust(bot_id, session_id, title, summary, false)
    }

    /// Adds an Inbox item; it is marked untrusted when `untrusted` is set or its
    /// session carries the untrusted taint.
    pub fn add_postfach_with_trust(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        title: &str,
        summary: &str,
        untrusted: bool,
    ) -> Result<PostfachItem, DbError> {
        let now = Utc::now();
        let conn = self.lock_conn();
        let session_tainted = match session_id {
            Some(sid) => conn
                .query_row(
                    "SELECT untrusted FROM sessions WHERE id = ?1",
                    params![sid.to_string()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .is_some_and(|v| v != 0),
            None => false,
        };
        let item = PostfachItem {
            id: Uuid::new_v4(),
            bot_id,
            session_id,
            title: title.trim().to_owned(),
            summary: summary.trim().to_owned(),
            read: false,
            created_at: now,
            untrusted: untrusted || session_tainted,
        };
        conn.execute(
            "INSERT INTO postfach (id, bot_id, session_id, title, summary, read, created_at, untrusted)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)",
            params![
                item.id.to_string(),
                item.bot_id.to_string(),
                item.session_id.map(|u| u.to_string()),
                item.title,
                item.summary,
                item.created_at.to_rfc3339(),
                i64::from(item.untrusted),
            ],
        )?;
        Ok(item)
    }

    pub fn mark_postfach_read(&self, item_id: Uuid) -> Result<PostfachItem, DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "UPDATE postfach SET read = 1 WHERE id = ?1",
            params![item_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::PostfachNotFound(item_id));
        }
        conn.query_row(
            "SELECT id, bot_id, session_id, title, summary, read, created_at, untrusted
             FROM postfach WHERE id = ?1",
            params![item_id.to_string()],
            row_to_postfach,
        )
        .optional()?
        .ok_or(DbError::PostfachNotFound(item_id))
    }

    // =========================================================================
    // Shared User Core Proposals (`shared/USER.md`)
    // =========================================================================

    pub fn list_proposals(&self) -> Result<Vec<UserCoreProposal>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, session_id, proposed_text, reason, status, created_at
             FROM user_core_proposals ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_proposal)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    pub fn get_proposal(&self, proposal_id: Uuid) -> Result<UserCoreProposal, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, bot_id, session_id, proposed_text, reason, status, created_at
             FROM user_core_proposals WHERE id = ?1",
            params![proposal_id.to_string()],
            row_to_proposal,
        )
        .optional()?
        .ok_or(DbError::ProposalNotFound(proposal_id))
    }

    pub fn create_proposal(
        &self,
        bot_id: Uuid,
        session_id: Option<Uuid>,
        proposed_text: &str,
        reason: &str,
    ) -> Result<UserCoreProposal, DbError> {
        let _ = self.get_bot(bot_id)?;
        let text = proposed_text.trim();
        if text.is_empty() {
            return Err(DbError::InvalidInput(
                "proposed_text cannot be empty".to_owned(),
            ));
        }
        let now = Utc::now();
        let proposal = UserCoreProposal {
            id: Uuid::new_v4(),
            bot_id,
            session_id,
            proposed_text: text.to_owned(),
            reason: reason.trim().to_owned(),
            status: ProposalStatus::Pending,
            created_at: now,
        };
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO user_core_proposals (id, bot_id, session_id, proposed_text, reason, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)",
            params![
                proposal.id.to_string(),
                proposal.bot_id.to_string(),
                proposal.session_id.map(|u| u.to_string()),
                proposal.proposed_text,
                proposal.reason,
                proposal.created_at.to_rfc3339(),
            ],
        )?;
        Ok(proposal)
    }

    /// Resolves a pending proposal under the store lock so concurrent approvals
    /// cannot race. When `approve == true`, appends cleanly to `shared/USER.md`
    /// with provenance and enforces the hard 4,096-byte budget.
    pub fn resolve_proposal(
        &self,
        proposal_id: Uuid,
        approve: bool,
    ) -> Result<UserCoreProposal, DbError> {
        let conn = self.lock_conn();
        let mut proposal = conn
            .query_row(
                "SELECT id, bot_id, session_id, proposed_text, reason, status, created_at
                 FROM user_core_proposals WHERE id = ?1",
                params![proposal_id.to_string()],
                row_to_proposal,
            )
            .optional()?
            .ok_or(DbError::ProposalNotFound(proposal_id))?;

        if proposal.status != ProposalStatus::Pending {
            return Err(DbError::ProposalAlreadyResolved(proposal_id));
        }

        let new_status = if approve {
            let bot_name: String = conn
                .query_row(
                    "SELECT name FROM bots WHERE id = ?1",
                    params![proposal.bot_id.to_string()],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or_else(|| proposal.bot_id.to_string());

            let user_md_path = self.shared_user_md_path();
            let existing = if user_md_path.exists() {
                fs::read_to_string(&user_md_path)?
            } else {
                String::new()
            };

            let date = Utc::now().format("%Y-%m-%d");
            let prefix = if existing.is_empty() || existing.ends_with("\n\n") {
                ""
            } else if existing.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            let addition = format!(
                "{prefix}<!-- approved from bot {bot_name} on {date} -->\n{}\n",
                proposal.proposed_text.trim()
            );

            let new_len = existing.len() + addition.len();
            if new_len > USER_CORE_MAX_BYTES {
                return Err(DbError::UserCoreBudgetExceeded {
                    current: existing.len(),
                    addition: addition.len(),
                    limit: USER_CORE_MAX_BYTES,
                });
            }

            if let Some(parent) = user_md_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut updated_content = existing;
            updated_content.push_str(&addition);
            fs::write(&user_md_path, updated_content)?;

            ProposalStatus::Approved
        } else {
            ProposalStatus::Rejected
        };

        conn.execute(
            "UPDATE user_core_proposals SET status = ?1 WHERE id = ?2",
            params![new_status.as_str(), proposal_id.to_string()],
        )?;
        proposal.status = new_status;
        Ok(proposal)
    }
}

/// Canonical schedule spec: plain-language `at` expressions become RFC 3339 instants.
pub(crate) fn normalize_schedule_spec(
    kind: JobKind,
    raw: &str,
    now: DateTime<Utc>,
    zone: &crate::when::JobZone,
) -> Result<String, DbError> {
    let trimmed = raw.trim();
    if kind != JobKind::At {
        return Ok(trimmed.to_owned());
    }
    crate::when::normalize_at_spec(trimmed, now, zone).map_err(DbError::InvalidSchedule)
}

fn validate_action_prompt(action: &JobAction, prompt: &str) -> Result<(), DbError> {
    if matches!(action, JobAction::Reminder) && prompt.trim().is_empty() {
        return Err(DbError::InvalidInput(
            "reminder action requires a non-empty reminder text".to_owned(),
        ));
    }
    Ok(())
}

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let id_str: String = row.get(0)?;
    let bot_id_str: String = row.get(1)?;
    let name: String = row.get(2)?;
    let kind_str: String = row.get(3)?;
    let spec: String = row.get(4)?;
    let prompt: String = row.get(5)?;
    let target_str: String = row.get(6)?;
    let active_hours: Option<String> = row.get(7)?;
    let idle_only_i64: i64 = row.get(8)?;
    let pre_check_cmd: Option<String> = row.get(9)?;
    let quota_policy_str: String = row.get(10)?;
    let action_json: String = row.get(11)?;
    let delivery_str: String = row.get(12)?;
    let use_local_tz_i64: i64 = row.get(13)?;
    let enabled_i64: i64 = row.get(14)?;
    let webhook_secret: Option<String> = row.get(15)?;
    let next_run_str: Option<String> = row.get(16)?;
    let last_run_str: Option<String> = row.get(17)?;
    let created_str: String = row.get(18)?;
    let timezone: Option<String> = row.get(19)?;
    let deliver_to_json: Option<String> = row.get(20)?;

    let target = if target_str == "main" {
        JobTarget::Main
    } else {
        JobTarget::Thread
    };

    let action: JobAction = crate::config_validate::parse_stored_or_default(
        &format!("job:{name}"),
        "action",
        &action_json,
    );

    Ok(Job {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        name,
        kind: JobKind::parse_str(&kind_str),
        spec,
        prompt,
        target,
        active_hours,
        idle_only: idle_only_i64 != 0,
        pre_check_cmd,
        quota_policy: QuotaPolicy::parse_str(&quota_policy_str),
        action,
        delivery: JobDelivery::parse_str(&delivery_str),
        use_local_tz: use_local_tz_i64 != 0,
        timezone,
        deliver_to: deliver_to_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default(),
        enabled: enabled_i64 != 0,
        webhook_secret,
        next_run_at: parse_opt_rfc3339(next_run_str),
        last_run_at: parse_opt_rfc3339(last_run_str),
        created_at: parse_rfc3339_or_now(&created_str),
    })
}

pub(super) fn row_to_job_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRun> {
    let id_str: String = row.get(0)?;
    let job_id_str: String = row.get(1)?;
    let bot_id_str: String = row.get(2)?;
    let trigger: String = row.get(3)?;
    let outcome_str: String = row.get(4)?;
    let session_str: Option<String> = row.get(5)?;
    let summary: String = row.get(6)?;
    let started_str: String = row.get(7)?;
    let finished_str: Option<String> = row.get(8)?;
    let duration_i64: Option<i64> = row.get(9)?;

    Ok(JobRun {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        job_id: Uuid::parse_str(&job_id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        trigger,
        outcome: JobRunOutcome::parse_str(&outcome_str),
        session_id: session_str.and_then(|s| Uuid::parse_str(&s).ok()),
        summary,
        started_at: parse_rfc3339_or_now(&started_str),
        finished_at: parse_opt_rfc3339(finished_str),
        duration_ms: duration_i64.and_then(|v| u64::try_from(v).ok()),
    })
}

fn row_to_postfach(row: &rusqlite::Row<'_>) -> rusqlite::Result<PostfachItem> {
    let id_str: String = row.get(0)?;
    let bot_id_str: String = row.get(1)?;
    let session_str: Option<String> = row.get(2)?;
    let title: String = row.get(3)?;
    let summary: String = row.get(4)?;
    let read_i64: i64 = row.get(5)?;
    let created_str: String = row.get(6)?;
    let untrusted: i64 = row.get(7)?;

    Ok(PostfachItem {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        session_id: session_str.and_then(|s| Uuid::parse_str(&s).ok()),
        title,
        summary,
        read: read_i64 != 0,
        created_at: parse_rfc3339_or_now(&created_str),
        untrusted: untrusted != 0,
    })
}

fn row_to_proposal(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserCoreProposal> {
    let id_str: String = row.get(0)?;
    let bot_id_str: String = row.get(1)?;
    let session_str: Option<String> = row.get(2)?;
    let proposed_text: String = row.get(3)?;
    let reason: String = row.get(4)?;
    let status_str: String = row.get(5)?;
    let created_str: String = row.get(6)?;

    let status = match status_str.as_str() {
        "approved" => ProposalStatus::Approved,
        "rejected" => ProposalStatus::Rejected,
        _ => ProposalStatus::Pending,
    };

    Ok(UserCoreProposal {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        bot_id: Uuid::parse_str(&bot_id_str).unwrap_or_else(|_| Uuid::nil()),
        session_id: session_str.and_then(|s| Uuid::parse_str(&s).ok()),
        proposed_text,
        reason,
        status,
        created_at: parse_rfc3339_or_now(&created_str),
    })
}
