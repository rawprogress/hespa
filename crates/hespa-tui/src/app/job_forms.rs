use super::*;

impl AppState {
    /// Resolves the `JobAction` for the currently active `Modal::CreateJob` state.
    pub fn resolve_modal_job_action(
        &self,
        action_idx: usize,
        action_arg: &str,
        backup_keep_last: Option<u32>,
    ) -> Result<JobAction, &'static str> {
        let choice = JOB_ACTION_CHOICES
            .get(action_idx)
            .copied()
            .unwrap_or(JobActionChoice::BotPrompt);
        let arg_trimmed = action_arg.trim();
        match choice {
            JobActionChoice::BotPrompt => Ok(JobAction::BotPrompt),
            JobActionChoice::EvolveLayerA => Ok(JobAction::EvolveLayerA),
            JobActionChoice::EvolveLayerB => {
                if let Ok(cid) = Uuid::parse_str(arg_trimmed) {
                    Ok(JobAction::EvolveLayerB { campaign_id: cid })
                } else if arg_trimmed.is_empty() {
                    self.evolution_campaigns
                        .first()
                        .map(|c| JobAction::EvolveLayerB { campaign_id: c.id })
                        .ok_or("Campaign UUID required for Evo-B")
                } else {
                    Err("Invalid Campaign UUID for Evo-B")
                }
            }
            JobActionChoice::Backup => Ok(JobAction::Backup {
                dest_dir: (!arg_trimmed.is_empty()).then(|| arg_trimmed.to_owned()),
                keep_last: backup_keep_last.or(Some(7)),
            }),
            JobActionChoice::Reminder => Ok(JobAction::Reminder),
            JobActionChoice::Digest => Ok(JobAction::Digest { summarize: false }),
            JobActionChoice::DigestSummary => Ok(JobAction::Digest { summarize: true }),
            JobActionChoice::MemoryReview => Ok(JobAction::MemoryReview),
            JobActionChoice::PlaybookQueue => {
                if !arg_trimmed.is_empty() {
                    Ok(JobAction::PlaybookQueue {
                        playbook: arg_trimmed.to_owned(),
                    })
                } else if let Some(first) = self.playbooks.first() {
                    Ok(JobAction::PlaybookQueue {
                        playbook: first.slug.clone(),
                    })
                } else {
                    Err("Playbook name required")
                }
            }
            JobActionChoice::EpicReport => Ok(JobAction::EpicReport {
                board: (!arg_trimmed.is_empty()).then(|| arg_trimmed.to_owned()),
            }),
        }
    }

    /// Creates a blank `Modal::CreateJob` modal (optionally pre-filled with a 1-click preset `1..=5`).
    pub fn open_new_job_modal(&self, preset: Option<u8>) -> Modal {
        let mut modal = Modal::CreateJob {
            editing_job_id: None,
            name: String::new(),
            kind_idx: 0,
            spec: String::new(),
            pre_check_cmd: String::new(),
            prompt: String::new(),
            action_idx: 0,
            action_arg: String::new(),
            backup_keep_last: Some(7),
            delivery_idx: 0,
            use_local_tz: true,
            active_hours: String::new(),
            deliver_to: String::new(),
            timezone: String::new(),
            field: 0,
        };
        if let Some(p) = preset {
            self.apply_job_preset_to_modal(&mut modal, p);
        }
        modal
    }

    /// Creates a `Modal::CreateJob` pre-filled to edit an existing Routine in place.
    pub fn open_edit_job_modal(&self, job: &Job) -> Modal {
        let kind_idx = JOB_KIND_CHOICES
            .iter()
            .position(|k| *k == job.kind)
            .unwrap_or(0);
        let action_idx = JobActionChoice::from_action(&job.action);
        let (action_arg, backup_keep_last) = match &job.action {
            JobAction::BotPrompt
            | JobAction::EvolveLayerA
            | JobAction::Reminder
            | JobAction::Digest { .. }
            | JobAction::MemoryReview => (String::new(), Some(7)),
            JobAction::EvolveLayerB { campaign_id } => (campaign_id.to_string(), Some(7)),
            JobAction::Backup {
                dest_dir,
                keep_last,
            } => (dest_dir.clone().unwrap_or_default(), *keep_last),
            JobAction::PlaybookQueue { playbook } => (playbook.clone(), Some(7)),
            JobAction::EpicReport { board } => (board.clone().unwrap_or_default(), Some(7)),
        };
        let delivery_idx = JOB_DELIVERY_CHOICES
            .iter()
            .position(|d| *d == job.delivery)
            .unwrap_or(0);
        Modal::CreateJob {
            editing_job_id: Some(job.id),
            name: job.name.clone(),
            kind_idx,
            spec: job.spec.clone(),
            pre_check_cmd: job.pre_check_cmd.clone().unwrap_or_default(),
            prompt: job.prompt.clone(),
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz: job.use_local_tz,
            active_hours: job.active_hours.clone().unwrap_or_default(),
            deliver_to: hespa_proto::DeliveryTarget::join(&job.deliver_to),
            timezone: job.timezone.clone().unwrap_or_default(),
            field: 0,
        }
    }

    /// A `Modal::CreateJob` prefilled for a one-shot reminder (`/remind`).
    pub fn open_remind_modal(&self, text: &str) -> Modal {
        let kind_idx = JOB_KIND_CHOICES
            .iter()
            .position(|k| *k == JobKind::At)
            .unwrap_or(0);
        let action_idx = JOB_ACTION_CHOICES
            .iter()
            .position(|c| *c == JobActionChoice::Reminder)
            .unwrap_or(0);
        Modal::CreateJob {
            editing_job_id: None,
            name: if text.trim().is_empty() {
                String::new()
            } else {
                reminder_job_name(text)
            },
            kind_idx,
            spec: String::new(),
            pre_check_cmd: String::new(),
            prompt: text.trim().to_owned(),
            action_idx,
            action_arg: String::new(),
            backup_keep_last: Some(7),
            delivery_idx: 0,
            use_local_tz: true,
            active_hours: String::new(),
            deliver_to: String::new(),
            timezone: String::new(),
            field: 2,
        }
    }

    /// A one-shot reminder job for the active bot (`/remind <when> | <text>`).
    pub fn build_reminder_spec(&self, when: &str, text: &str) -> Option<CreateJobSpec> {
        let bot_id = self.active_bot()?.id;
        let (when, text) = (when.trim(), text.trim());
        if when.is_empty() || text.is_empty() {
            return None;
        }
        Some(CreateJobSpec {
            bot_id,
            name: reminder_job_name(text),
            kind: JobKind::At,
            spec: when.to_owned(),
            prompt: text.to_owned(),
            target: JobTarget::Thread,
            active_hours: None,
            idle_only: false,
            pre_check_cmd: None,
            quota_policy: QuotaPolicy::Run,
            action: JobAction::Reminder,
            delivery: JobDelivery::InboxOnOutput,
            use_local_tz: true,
            timezone: None,
            deliver_to: Vec::new(),
        })
    }

    /// Applies one of the 5 domain-agnostic 1-click Routine presets (`1..=5`) to a `Modal::CreateJob`.
    pub fn apply_job_preset_to_modal(&self, modal: &mut Modal, preset: u8) -> bool {
        let Modal::CreateJob {
            editing_job_id,
            name,
            kind_idx,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz,
            active_hours,
            ..
        } = modal
        else {
            return false;
        };
        if editing_job_id.is_some() {
            return false;
        }
        let kind_pos = |k: JobKind| JOB_KIND_CHOICES.iter().position(|c| *c == k).unwrap_or(0);
        let deliv_pos = |d: JobDelivery| {
            JOB_DELIVERY_CHOICES
                .iter()
                .position(|c| *c == d)
                .unwrap_or(0)
        };
        match preset {
            1 => {
                // Nightly Skill Evolution (Layer A)
                *name = "nightly-skill-evolution".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 3 * * *".to_owned();
                *pre_check_cmd = String::new();
                *prompt = String::new();
                *action_idx = 1;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            2 => {
                // Weekly Code Archive (Layer B)
                *name = "weekly-code-archive".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 4 * * 0".to_owned();
                *pre_check_cmd = String::new();
                *prompt = String::new();
                *action_idx = 2;
                *action_arg = self
                    .evolution_campaigns
                    .first()
                    .map(|c| c.id.to_string())
                    .unwrap_or_default();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            3 => {
                // Daily Auto-Backup (0 LLM tokens)
                *name = "daily-auto-backup".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 2 * * *".to_owned();
                *pre_check_cmd = String::new();
                *prompt = String::new();
                *action_idx = 3;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            4 => {
                // Repo CI Watcher
                *name = "repo-ci-watcher".to_owned();
                *kind_idx = kind_pos(JobKind::Every);
                *spec = "1800".to_owned();
                *pre_check_cmd = "git status --porcelain".to_owned();
                *prompt = "Inspect repository status, failing tests, and CI checks; call nothing_to_do if green."
                    .to_owned();
                *action_idx = 0;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::InboxOnOutput);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            5 => {
                // Morning Brief
                *name = "morning-brief".to_owned();
                *kind_idx = kind_pos(JobKind::Cron);
                *spec = "0 8 * * 1-5".to_owned();
                *pre_check_cmd = String::new();
                *prompt =
                    "Summarize recent commits, open PRs, and today's top priorities concisely."
                        .to_owned();
                *action_idx = 0;
                *action_arg = String::new();
                *backup_keep_last = Some(7);
                *delivery_idx = deliv_pos(JobDelivery::ChannelPush);
                *use_local_tz = true;
                *active_hours = String::new();
                true
            }
            _ => false,
        }
    }

    /// Builds a `CreateJobSpec` from the `Modal::CreateJob` wizard (when creating a new routine).
    pub fn build_create_job_spec(&self) -> Option<CreateJobSpec> {
        let bot_id = self.active_bot()?.id;
        if let Modal::CreateJob {
            editing_job_id: None,
            name,
            kind_idx,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz,
            active_hours,
            deliver_to,
            timezone,
            ..
        } = &self.modal
        {
            let name_trimmed = name.trim();
            if name_trimmed.is_empty() {
                return None;
            }
            let action = self
                .resolve_modal_job_action(*action_idx, action_arg, *backup_keep_last)
                .ok()?;
            let prompt_trimmed = prompt.trim();
            if matches!(action, JobAction::BotPrompt | JobAction::Reminder)
                && prompt_trimmed.is_empty()
            {
                return None;
            }
            let deliver_to = hespa_proto::DeliveryTarget::parse_list(deliver_to).ok()?;
            let timezone = Some(timezone.trim().to_owned()).filter(|tz| !tz.is_empty());
            let kind = JOB_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(JobKind::Cron);
            let spec_trimmed = spec.trim();
            let effective_spec = if spec_trimmed.is_empty() {
                match kind {
                    JobKind::Cron => "0 9 * * 1-5",
                    JobKind::Heartbeat | JobKind::Every => "1800",
                    JobKind::FileWatch => ".",
                    JobKind::Webhook => "hook",
                    JobKind::At | JobKind::FeedWatch | JobKind::CalendarWatch => "",
                }
                .to_owned()
            } else {
                spec_trimmed.to_owned()
            };
            let pre_check = {
                let p = pre_check_cmd.trim();
                (!p.is_empty()).then(|| p.to_owned())
            };
            let active_hours_opt = {
                let a = active_hours.trim();
                (!a.is_empty()).then(|| a.to_owned())
            };
            let delivery = JOB_DELIVERY_CHOICES
                .get(*delivery_idx)
                .copied()
                .unwrap_or(JobDelivery::InboxOnOutput);
            return Some(CreateJobSpec {
                bot_id,
                name: name_trimmed.to_owned(),
                kind,
                spec: effective_spec,
                prompt: prompt_trimmed.to_owned(),
                target: JobTarget::Thread,
                active_hours: active_hours_opt,
                idle_only: false,
                pre_check_cmd: pre_check,
                quota_policy: QuotaPolicy::SkipWhenHigh,
                action,
                delivery,
                use_local_tz: *use_local_tz,
                timezone,
                deliver_to,
            });
        }
        None
    }

    /// Builds `(job_id, UpdateJobSpec)` from `Modal::CreateJob` when editing an existing routine.
    pub fn build_update_job_spec(&self) -> Option<(Uuid, UpdateJobSpec)> {
        if let Modal::CreateJob {
            editing_job_id: Some(job_id),
            name,
            kind_idx,
            spec,
            pre_check_cmd,
            prompt,
            action_idx,
            action_arg,
            backup_keep_last,
            delivery_idx,
            use_local_tz,
            active_hours,
            deliver_to,
            timezone,
            ..
        } = &self.modal
        {
            let name_trimmed = name.trim();
            if name_trimmed.is_empty() {
                return None;
            }
            let action = self
                .resolve_modal_job_action(*action_idx, action_arg, *backup_keep_last)
                .ok()?;
            let prompt_trimmed = prompt.trim();
            if matches!(action, JobAction::BotPrompt | JobAction::Reminder)
                && prompt_trimmed.is_empty()
            {
                return None;
            }
            let deliver_to = hespa_proto::DeliveryTarget::parse_list(deliver_to).ok()?;
            let timezone = Some(timezone.trim().to_owned()).filter(|tz| !tz.is_empty());
            let kind = JOB_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(JobKind::Cron);
            let spec_trimmed = spec.trim();
            let effective_spec = if spec_trimmed.is_empty() {
                match kind {
                    JobKind::Cron => "0 9 * * 1-5",
                    JobKind::Heartbeat | JobKind::Every => "1800",
                    JobKind::FileWatch => ".",
                    JobKind::Webhook => "hook",
                    JobKind::At | JobKind::FeedWatch | JobKind::CalendarWatch => "",
                }
                .to_owned()
            } else {
                spec_trimmed.to_owned()
            };
            let pre_check = {
                let p = pre_check_cmd.trim();
                (!p.is_empty()).then(|| p.to_owned())
            };
            let active_hours_opt = {
                let a = active_hours.trim();
                (!a.is_empty()).then(|| a.to_owned())
            };
            let delivery = JOB_DELIVERY_CHOICES
                .get(*delivery_idx)
                .copied()
                .unwrap_or(JobDelivery::InboxOnOutput);
            return Some((
                *job_id,
                UpdateJobSpec {
                    name: Some(name_trimmed.to_owned()),
                    kind: Some(kind),
                    spec: Some(effective_spec),
                    prompt: Some(prompt_trimmed.to_owned()),
                    target: None,
                    active_hours: Some(active_hours_opt),
                    idle_only: None,
                    pre_check_cmd: Some(pre_check),
                    quota_policy: None,
                    action: Some(action),
                    delivery: Some(delivery),
                    use_local_tz: Some(*use_local_tz),
                    timezone: Some(timezone),
                    deliver_to: Some(deliver_to),
                    enabled: None,
                },
            ));
        }
        None
    }

    /// Durable run history entries for a specific routine, ordered newest-first.
    pub fn runs_for_job(&self, job_id: Uuid) -> Vec<&JobRun> {
        let mut runs: Vec<&JobRun> = self
            .job_runs
            .iter()
            .filter(|r| r.job_id == job_id)
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        runs
    }

    /// Builds a `CreateLibraryItemSpec` from `Modal::Library` Create sub-view.
    pub fn build_create_library_item_spec(&self) -> Option<CreateLibraryItemSpec> {
        if let Modal::Library {
            mode:
                LibraryModalMode::Create {
                    kind_idx,
                    name,
                    description,
                    content,
                    ..
                },
            ..
        } = &self.modal
        {
            let n = name.trim();
            let c = content.trim();
            if n.is_empty() || c.is_empty() {
                return None;
            }
            let kind = LIBRARY_KIND_CHOICES
                .get(*kind_idx)
                .copied()
                .unwrap_or(LibraryItemKind::Skill);
            return Some(CreateLibraryItemSpec {
                kind,
                name: n.to_owned(),
                description: description.trim().to_owned(),
                content: c.to_owned(),
            });
        }
        None
    }
}
