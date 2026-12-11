use super::*;

pub(super) async fn execute_tool(
    manager: &Arc<SessionManager>,
    ctx: &McpSessionContext,
    tool_name: &str,
    args: &Value,
) -> Result<String, String> {
    let untrusted = manager.is_session_untrusted(ctx.session_id).await;
    // `channel_send` could carry injected content out of a tainted session: it stays
    // available only when the source of that content is trusted with tools
    // (`[email|webhooks|watch|github] trust_tools`).
    let trusted_send =
        tool_name == "channel_send" && !manager.session_tools_restricted(ctx.session_id).await;
    if untrusted && !untrusted_tool_allowed(tool_name) && !trusted_send {
        return Err(format!(
            "Blocked: `{tool_name}` is disabled during untrusted webhook turns. This session has \
             ingested external (webhook/GitHub) content, so privileged Hespa tools stay disabled \
             for its lifetime; ask the operator to continue in a fresh thread."
        ));
    }

    match tool_name {
        "thread_open" => {
            let title = req_str(args, "title")?;
            let task = req_str(args, "task")?;
            let use_worktree = args
                .get("worktree")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // A thread opened from tainted context inherits the taint: otherwise an
            // injected payload could launder itself into a fully trusted turn. The taint is
            // applied at creation so `.hespa.toml` `worktree_setup` is already refused.
            let parent_untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let thread = manager
                .create_thread_with_worktree(
                    ctx.bot_id,
                    title,
                    use_worktree,
                    parent_untrusted
                        .then_some(crate::manager::TaintSource::Inherit(ctx.session_id)),
                )
                .await
                .map_err(|e| e.to_string())?;
            let prompt = format!(
                "[Thread `{title}` opened from Main]\n\n{task}\n\nWhen finished, call the `thread_done` MCP tool with a concise summary."
            );
            manager
                .send_message(thread.id, Uuid::new_v4(), prompt, InboxMode::Queue)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(ref wt) = thread.worktree_path {
                Ok(format!(
                    "Opened thread `{}` (id={}, worktree={}) and dispatched task asynchronously.",
                    thread.title, thread.id, wt
                ))
            } else {
                Ok(format!(
                    "Opened thread `{}` (id={}) and dispatched task asynchronously.",
                    thread.title, thread.id
                ))
            }
        }
        "thread_done" => {
            let summary = req_str(args, "summary")?;
            let session = manager
                .get_session(ctx.session_id)
                .map_err(|e| e.to_string())?;
            let _ = manager.set_session_status(ctx.session_id, SessionStatus::Done);

            let full_summary = if let Some(ref wt) = session.worktree_path {
                let diff = crate::worktree::worktree_diff_summary(Path::new(wt)).await;
                format!("{summary}\n\n[Worktree `{wt}` diff summary]\n{diff}")
            } else {
                summary.to_owned()
            };

            if let Some(parent_id) = session.parent_id {
                let notice = format!("[Thread `{}` finished]\n{full_summary}", session.title);
                manager
                    .record_system_notice(parent_id, ctx.bot_id, notice)
                    .map_err(|e| e.to_string())?;
            }
            let job_run = manager
                .on_active_job_run_thread_done(ctx.session_id, &full_summary)
                .await;
            if let Some((job_id, job_name, delivery)) = job_run {
                manager.deliver_job_run_output(
                    &crate::manager::JobOutputCtx {
                        job_id,
                        bot_id: ctx.bot_id,
                        session_id: Some(ctx.session_id),
                        job_name: &job_name,
                        delivery,
                        untrusted: false,
                    },
                    JobRunOutcome::Succeeded,
                    &full_summary,
                );
            } else {
                let _ = manager.add_postfach(
                    ctx.bot_id,
                    Some(ctx.session_id),
                    &session.title,
                    &full_summary,
                );
            }
            Ok(format!(
                "Thread `{}` marked done, summary delivered to Main chat and Inbox.",
                session.title
            ))
        }
        "bot_message" => {
            let target_name = req_str(args, "bot_name")?;
            let message = req_str(args, "message")?;

            let bots = manager.list_bots().map_err(|e| e.to_string())?;
            let Some(target) = bots.iter().find(|b| b.name == target_name).or_else(|| {
                bots.iter()
                    .find(|b| b.name.eq_ignore_ascii_case(target_name))
            }) else {
                return Err(format!("Target bot `{target_name}` not found"));
            };
            let sessions = manager
                .list_sessions(target.id)
                .map_err(|e| e.to_string())?;
            let Some(main) = sessions.iter().find(|s| s.kind == SessionKind::Main) else {
                return Err(format!("Target bot `{target_name}` has no Main session"));
            };

            let remaining = manager
                .mcp_registry()
                .consume_wake_budget(ctx.bot_id)
                .await?;

            let sender_name = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "unknown".to_owned());

            let envelope = format!("[Message from bot `{sender_name}`]\n{message}");
            manager
                .send_message(main.id, Uuid::new_v4(), envelope, InboxMode::Queue)
                .await
                .map_err(|e| e.to_string())?;

            Ok(format!(
                "Delivered asynchronous message to `{}` (remaining wakeup budget: {remaining}/{BOT_MESSAGE_BUDGET}).",
                target.name
            ))
        }
        "history_search" => {
            let query = req_str(args, "query")?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(10)
                .min(50);
            let (scope, scope_note) = cross_bot_scope(manager, ctx, args, untrusted);
            let hits = manager
                .search_history(query, scope, limit)
                .map_err(|e| e.to_string())?;
            if hits.is_empty() {
                return Ok(format!("{scope_note}No matching history events found."));
            }
            let formatted = hits
                .into_iter()
                .map(|h| {
                    let sid = h.session_id.to_string();
                    let short_sid = sid.get(..8).unwrap_or(&sid);
                    format!(
                        "- [{} | session {} #{}] {}",
                        h.ts.format("%Y-%m-%d %H:%M UTC"),
                        short_sid,
                        h.seq,
                        h.snippet
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(format!("{scope_note}{formatted}"))
        }
        "bot_list" => {
            let bots = manager.list_bots().map_err(|e| e.to_string())?;
            if bots.is_empty() {
                return Ok("No bots configured.".to_owned());
            }
            let lines = bots
                .into_iter()
                .map(|b| {
                    format!(
                        "- {} (model={}, workspace={})",
                        b.name,
                        b.model.as_deref().unwrap_or("default"),
                        b.workspace_path
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "bot_create" => {
            let name = req_str(args, "name")?;
            let workspace_path = req_str(args, "workspace_path")?;
            let persona = args
                .get("persona")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let engine = args
                .get("engine")
                .and_then(Value::as_str)
                .map(EngineKind::parse_str)
                .unwrap_or(EngineKind::ClaudeCode);
            // Bots may only pick a built-in ACP preset, never an arbitrary command line.
            let acp = args
                .get("acp_preset")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(hespa_proto::AcpAgentConfig::from_preset);
            if engine == EngineKind::Acp && acp.is_none() {
                return Err("engine `acp` requires `acp_preset`".to_owned());
            }
            let caller = manager.get_bot(ctx.bot_id).map_err(|e| e.to_string())?;
            let permissions = caller.permissions;
            // Fail closed: a sandboxed bot must never be able to mint an unsandboxed one.
            let caller_sandbox = manager
                .list_bot_sandboxes()
                .map_err(|e| format!("cannot read caller sandbox config: {e}"))?
                .into_iter()
                .find(|s| s.bot_id == ctx.bot_id)
                .ok_or_else(|| "cannot read caller sandbox config".to_owned())?;
            if caller_sandbox.mode != SandboxMode::Off {
                check_sandboxed_child_workspace(&caller.workspace_path, workspace_path)?;
            }
            let (bot, main) = manager
                .create_bot(&CreateBotSpec {
                    acp: acp.filter(|_| engine == EngineKind::Acp),
                    name: name.to_owned(),
                    engine,
                    workspace_path: workspace_path.to_owned(),
                    persona,
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions,
                })
                .map_err(|e| e.to_string())?;
            if caller_sandbox.mode != SandboxMode::Off
                && let Err(err) = manager
                    .set_bot_sandbox(
                        bot.id,
                        caller_sandbox.mode,
                        caller_sandbox.image.as_deref(),
                        caller_sandbox.network_none,
                    )
                    .await
            {
                let _ = manager.delete_bot(bot.id).await;
                return Err(format!(
                    "refusing to create an unsandboxed bot from a sandboxed caller: {err}"
                ));
            }
            let sandbox_note = if caller_sandbox.mode == SandboxMode::Off {
                String::new()
            } else {
                format!(", sandbox={} (inherited)", caller_sandbox.mode.as_str())
            };
            Ok(format!(
                "Created bot `{}` (id={}, main_session={}{sandbox_note})",
                bot.name, bot.id, main.id
            ))
        }
        "channel_send" => {
            let target = req_str(args, "target")?;
            let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
            let files = match args
                .get("file")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|f| !f.is_empty())
            {
                Some(path) => {
                    let workspace = manager
                        .session_workspace_path(ctx.session_id)
                        .map_err(|e| e.to_string())?;
                    vec![manager.register_channel_file(
                        Some(ctx.session_id),
                        path,
                        Some(&workspace),
                    )?]
                }
                None => Vec::new(),
            };
            let report = manager
                .send_to_channel(target, text, files, Some(ctx.bot_id), Some(ctx.session_id))
                .await;
            match report.error {
                None => Ok(report.summary()),
                Some(_) => Err(report.summary()),
            }
        }
        "nothing_to_do" => {
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("nothing to report");
            let _ = manager.record_event_quiet(
                ctx.session_id,
                ctx.bot_id,
                EventPayload::SystemNotice {
                    message: format!("silent check: {reason}"),
                },
            );
            manager
                .mark_active_job_run_nothing_to_do(ctx.session_id, reason)
                .await;
            Ok("Acknowledged silent check.".to_owned())
        }
        "schedule_create" => {
            let name = req_str(args, "name")?;
            let kind_str = req_str(args, "kind")?;
            let kind = match kind_str {
                "cron" => JobKind::Cron,
                "every" => JobKind::Every,
                "at" => JobKind::At,
                "heartbeat" => JobKind::Heartbeat,
                "webhook" => JobKind::Webhook,
                "file_watch" => JobKind::FileWatch,
                "feed_watch" => JobKind::FeedWatch,
                "calendar_watch" => JobKind::CalendarWatch,
                other => {
                    return Err(format!(
                        "invalid job kind `{other}`; expected cron, every, at, heartbeat, webhook, file_watch, feed_watch, or calendar_watch"
                    ));
                }
            };
            let spec = req_str(args, "spec")?;
            let action = parse_mcp_job_action(args.get("action"))?;
            let prompt = if matches!(action, JobAction::BotPrompt | JobAction::Reminder) {
                req_str(args, "prompt")?.to_owned()
            } else {
                args.get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            let target = match args.get("target").and_then(Value::as_str) {
                Some("main") => JobTarget::Main,
                Some("thread") | None => JobTarget::Thread,
                Some(other) => {
                    return Err(format!(
                        "invalid target `{other}`; expected `main` or `thread`"
                    ));
                }
            };
            let active_hours = args
                .get("active_hours")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let idle_only = args
                .get("idle_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let pre_check_cmd = args
                .get("pre_check_cmd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let quota_policy = args
                .get("quota_policy")
                .and_then(Value::as_str)
                .map(QuotaPolicy::parse_str)
                .unwrap_or(QuotaPolicy::SkipWhenHigh);
            let delivery = args
                .get("delivery")
                .and_then(Value::as_str)
                .map(JobDelivery::parse_str)
                .unwrap_or_default();
            let use_local_tz = args
                .get("use_local_tz")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let deliver_to = parse_mcp_deliver_to(args.get("deliver_to"))?;
            let timezone = args
                .get("timezone")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let job = manager
                .create_job_from_agent(
                    &CreateJobSpec {
                        bot_id: ctx.bot_id,
                        name: name.to_owned(),
                        kind,
                        spec: spec.to_owned(),
                        prompt,
                        target,
                        active_hours,
                        idle_only,
                        pre_check_cmd,
                        quota_policy,
                        action,
                        delivery,
                        use_local_tz,
                        timezone,
                        deliver_to,
                    },
                    ctx.session_id,
                )
                .map_err(|e| e.to_string())?;

            let next_desc = job
                .next_run_at
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "on-trigger".to_owned());
            Ok(format!(
                "Created {} job `{}` (id={}, next_run={next_desc}).",
                job.kind.as_str(),
                job.name,
                job.id
            ))
        }
        "schedule_list" => {
            let (scope, scope_note) = cross_bot_scope(manager, ctx, args, untrusted);
            let jobs = manager.list_jobs(scope).map_err(|e| e.to_string())?;
            if jobs.is_empty() {
                return Ok(format!("{scope_note}No scheduled jobs configured."));
            }
            let lines = jobs
                .into_iter()
                .map(|j| {
                    let state = if j.enabled { "enabled" } else { "paused" };
                    let next = j
                        .next_run_at
                        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
                        .unwrap_or_else(|| "none".to_owned());
                    let to = if j.deliver_to.is_empty() {
                        String::new()
                    } else {
                        format!(" | to={}", hespa_proto::DeliveryTarget::join(&j.deliver_to))
                    };
                    format!(
                        "- {} [{}] ({}: `{}` | {} | {} | next={}{to})",
                        j.name,
                        j.id,
                        j.kind.as_str(),
                        j.spec,
                        j.action.kind_str(),
                        state,
                        next
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(format!("{scope_note}{lines}"))
        }
        "schedule_delete" => {
            let job_id_str = req_str(args, "job_id")?;
            let job_id = Uuid::parse_str(job_id_str)
                .map_err(|_| format!("invalid UUID for `job_id`: `{job_id_str}`"))?;
            let job = manager.get_job(job_id).map_err(|e| e.to_string())?;
            if job.bot_id != ctx.bot_id {
                return Err(
                    "Forbidden: cannot delete a scheduled job owned by another bot.".to_owned(),
                );
            }
            manager.delete_job(job_id).map_err(|e| e.to_string())?;
            Ok(format!("Deleted job `{job_id}`."))
        }
        "user_core_propose" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `user_core_propose` is disabled during untrusted webhook turns."
                        .to_owned(),
                );
            }
            let proposed_text = req_str(args, "proposed_text")?;
            let reason = req_str(args, "reason")?;
            let proposal = manager
                .create_proposal(ctx.bot_id, Some(ctx.session_id), proposed_text, reason)
                .map_err(|e| e.to_string())?;
            if manager.auto_confirm_memory() {
                match manager.resolve_proposal(proposal.id, true) {
                    Ok(approved) => {
                        return Ok(format!(
                            "Auto-approved shared/USER.md proposal (id={}) and appended to shared/USER.md.",
                            approved.id
                        ));
                    }
                    Err(err) => {
                        warn!(
                            proposal_id = %proposal.id,
                            error = %err,
                            "auto-confirm for user_core_propose failed; leaving proposal pending"
                        );
                    }
                }
            }
            Ok(format!(
                "Submitted shared/USER.md proposal (id={}). It awaits explicit user approval before modifying USER.md.",
                proposal.id
            ))
        }
        "knowledge_search" => {
            let query = req_str(args, "query")?;
            let untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let hits = manager
                .search_knowledge_for(query, untrusted)
                .map_err(|e| e.to_string())?;
            if hits.is_empty() {
                return Ok("No matching knowledge documents found.".to_owned());
            }
            let formatted = hits
                .into_iter()
                .map(|h| {
                    if h.source.is_shared() {
                        format!("- [{}.md] {}", h.name, h.snippet)
                    } else {
                        format!("- [{}] {}", h.name, h.snippet)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(formatted)
        }
        "knowledge_read" => {
            let name = req_str(args, "name")?;
            let untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let doc = manager
                .read_knowledge_for(name, untrusted)
                .map_err(|e| e.to_string())?;
            Ok(format!("# {}\n\n{}", doc.name, doc.content))
        }
        "knowledge_list" => {
            let folder = args
                .get("folder")
                .and_then(Value::as_str)
                .map(|f| f.trim().trim_start_matches('/'))
                .unwrap_or("");
            const MAX_NAMES: usize = 300;
            let untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let docs = manager
                .list_knowledge_for(untrusted)
                .map_err(|e| e.to_string())?;
            let names: Vec<String> = docs
                .into_iter()
                .filter(|d| {
                    folder.is_empty()
                        || d.name
                            .strip_prefix(hespa_proto::KNOWLEDGE_VAULT_PREFIX)
                            .is_some_and(|rel| rel.starts_with(folder))
                })
                .map(|d| d.name)
                .collect();
            if names.is_empty() {
                return Ok("No knowledge documents found.".to_owned());
            }
            let total = names.len();
            let mut out = names
                .into_iter()
                .take(MAX_NAMES)
                .map(|n| format!("- {n}"))
                .collect::<Vec<_>>()
                .join("\n");
            if total > MAX_NAMES {
                out.push_str(&format!(
                    "\n… {} more (narrow with `folder`)",
                    total - MAX_NAMES
                ));
            }
            Ok(out)
        }
        "remote_bot_message" => {
            let host_name = req_str(args, "host_name")?;
            let bot_name = req_str(args, "bot_name")?;
            let message = req_str(args, "message")?;
            let remaining = manager
                .mcp_registry()
                .consume_wake_budget(ctx.bot_id)
                .await?;

            let sender_name = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "unknown".to_owned());
            let envelope = format!(
                "[Remote message from bot `{sender_name}` on host `{}`]\n{message}",
                manager.host_name()
            );

            let delivery_id = manager
                .send_remote_message(host_name, bot_name, &envelope)
                .await
                .map_err(|e| e.to_string())?;

            Ok(format!(
                "Delivered asynchronous message to `{bot_name}@{host_name}` (delivery_id={delivery_id}, remaining wakeup budget: {remaining}/{BOT_MESSAGE_BUDGET})."
            ))
        }
        "memory_remember" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `memory_remember` is disabled during untrusted webhook turns to prevent memory poisoning."
                        .to_owned(),
                );
            }
            let subject = req_str(args, "subject")?;
            let predicate = req_str(args, "predicate")?;
            let object = req_str(args, "object")?;
            let cardinality = match args
                .get("cardinality")
                .and_then(Value::as_str)
                .map(str::trim)
            {
                Some(raw) if !raw.is_empty() => {
                    Some(hespa_memory::Cardinality::parse(raw).ok_or_else(|| {
                        format!("invalid `cardinality` `{raw}` (expected one|many)")
                    })?)
                }
                _ => None,
            };

            let valid_from = match args
                .get("valid_from")
                .and_then(Value::as_str)
                .map(str::trim)
            {
                Some(ts) if !ts.is_empty() => Some(
                    DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&Utc))
                        .map_err(|err| format!("invalid RFC3339 `valid_from` `{ts}`: {err}"))?,
                ),
                _ => None,
            };

            // Auto-confirm promotes trusted session facts directly to `Confirmed`;
            // in manual mode (`auto_confirm_memory == false`), LLMs stay `Inferred`.
            let epistemic = if manager.auto_confirm_memory() {
                EpistemicState::Confirmed
            } else {
                EpistemicState::Inferred
            };
            let base_salience = match args.get("confidence") {
                Some(Value::Number(n)) => {
                    let c = n.as_f64().unwrap_or(0.5).clamp(0.0, 1.0);
                    Some((c - 0.5) * 2.0)
                }
                _ => None,
            };

            let source_seq = manager.get_session(ctx.session_id).ok().map(|s| s.last_seq);
            let spec = RememberFactSpec {
                bot_id: Some(ctx.bot_id),
                subject: subject.to_owned(),
                predicate: predicate.to_owned(),
                object: object.to_owned(),
                valid_from,
                source_session_id: Some(ctx.session_id),
                source_seq,
                epistemic,
                base_salience,
            };

            let outcome = manager
                .remember_memory_with_cardinality(&spec, cardinality)
                .map_err(|e| e.to_string())?;

            if outcome.deduplicated {
                Ok(format!(
                    "Reinforced existing memory fact id={} (`{}` `{}` `{}` | epistemic={}, access_count={}).",
                    outcome.fact.id,
                    outcome.fact.subject,
                    outcome.fact.predicate,
                    outcome.fact.object,
                    outcome.fact.epistemic.as_str(),
                    outcome.fact.access_count,
                ))
            } else if outcome.superseded_ids.is_empty() {
                Ok(format!(
                    "Remembered fact id={} (`{}` `{}` `{}` | epistemic={}, cardinality={}, valid_from={}).",
                    outcome.fact.id,
                    outcome.fact.subject,
                    outcome.fact.predicate,
                    outcome.fact.object,
                    outcome.fact.epistemic.as_str(),
                    outcome.cardinality.as_str(),
                    outcome.fact.valid_from.to_rfc3339(),
                ))
            } else {
                let superseded_list = outcome
                    .superseded_ids
                    .iter()
                    .map(Uuid::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!(
                    "Remembered fact id={} (`{}` `{}` `{}` | epistemic={}, valid_from={}). Superseded contradicting fact IDs: [{superseded_list}].",
                    outcome.fact.id,
                    outcome.fact.subject,
                    outcome.fact.predicate,
                    outcome.fact.object,
                    outcome.fact.epistemic.as_str(),
                    outcome.fact.valid_from.to_rfc3339(),
                ))
            }
        }
        "memory_recall" => {
            let query = req_str(args, "query")?;
            let as_of = match args.get("as_of").and_then(Value::as_str).map(str::trim) {
                Some(ts) if !ts.is_empty() => Some(
                    DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&Utc))
                        .map_err(|err| format!("invalid RFC3339 `as_of` `{ts}`: {err}"))?,
                ),
                _ => None,
            };
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(10)
                .clamp(1, 50);

            let hits = manager
                .recall_memory_hybrid(query, Some(ctx.bot_id), as_of, limit)
                .await
                .map_err(|e| e.to_string())?;
            if hits.is_empty() {
                return Ok("No matching memory facts recalled.".to_owned());
            }

            let lines = hits
                .into_iter()
                .map(|h| {
                    let src_sid = h
                        .fact
                        .source_session_id
                        .map(|u| u.to_string())
                        .unwrap_or_else(|| "none".to_owned());
                    format!(
                        "- id={} | {} {} {} | epistemic={} | valid_from={} | activation={:.2} | hop_distance={} | source_session_id={}",
                        h.fact.id,
                        h.fact.subject,
                        h.fact.predicate,
                        h.fact.object,
                        h.fact.epistemic.as_str(),
                        h.fact.valid_from.to_rfc3339(),
                        h.activation,
                        h.hop_distance,
                        src_sid,
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "memory_invalidate" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `memory_invalidate` is disabled during untrusted webhook turns."
                        .to_owned(),
                );
            }
            let fact_id_str = req_str(args, "fact_id")?;
            let fact_id = Uuid::parse_str(fact_id_str)
                .map_err(|_| format!("invalid UUID for `fact_id`: `{fact_id_str}`"))?;
            let existing_fact = manager
                .get_memory_fact(fact_id)
                .map_err(|e| e.to_string())?;
            if existing_fact.bot_id != Some(ctx.bot_id) {
                return Err(
                    "Forbidden: cannot invalidate a global or another bot's memory fact."
                        .to_owned(),
                );
            }
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let fact = manager
                .invalidate_memory(fact_id, reason)
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Invalidated memory fact id={} (`{}` `{}` `{}` | reason={}).",
                fact.id,
                fact.subject,
                fact.predicate,
                fact.object,
                fact.invalidation_reason.as_deref().unwrap_or("invalidated"),
            ))
        }
        "memory_history" => {
            let subject = req_str(args, "subject")?;
            let predicate = args
                .get("predicate")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            // Same scope as `memory_recall`: global facts and the calling bot's own.
            let facts: Vec<_> = manager
                .memory_history(subject, predicate)
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|fact| fact.bot_id.is_none_or(|owner| owner == ctx.bot_id))
                .collect();
            if facts.is_empty() {
                return Ok(format!("No memory history found for subject `{subject}`."));
            }
            let lines = facts
                .into_iter()
                .map(|f| {
                    let status = match f.valid_until {
                        Some(until) => format!(
                            "valid_until={} reason={}",
                            until.to_rfc3339(),
                            f.invalidation_reason.as_deref().unwrap_or("superseded")
                        ),
                        None => "ACTIVE".to_owned(),
                    };
                    format!(
                        "- id={} | {} {} {} | epistemic={} | valid_from={} | {} | observed_at={}",
                        f.id,
                        f.subject,
                        f.predicate,
                        f.object,
                        f.epistemic.as_str(),
                        f.valid_from.to_rfc3339(),
                        status,
                        f.observed_at.to_rfc3339(),
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "kanban_list" => {
            let board = args
                .get("board")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tasks = manager.list_kanban(board).map_err(|e| e.to_string())?;
            if tasks.is_empty() {
                return Ok("No Kanban tasks found.".to_owned());
            }
            let lines = tasks
                .into_iter()
                .map(|t| {
                    format!(
                        "- [{}] id={} | board={} | {} (retries={}/{})",
                        t.status.as_str(),
                        t.id,
                        t.board,
                        t.title,
                        t.retries,
                        t.max_retries
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "kanban_show" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let (task, comments) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let mut out = format!(
                "Task `{}` (id={})\nBoard: {} | Status: {} | Goal mode: {}\n",
                task.title,
                task.id,
                task.board,
                task.status.as_str(),
                task.goal_mode
            );
            if let Some(ref gate) = task.quality_gate_cmd {
                out.push_str(&format!("Quality gate: `{gate}`\n"));
            }
            if !task.parent_ids.is_empty() {
                let pids = task
                    .parent_ids
                    .iter()
                    .map(Uuid::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("Depends on: [{pids}]\n"));
            }
            if !task.body.trim().is_empty() {
                out.push_str(&format!("\n{}\n", task.body.trim()));
            }
            if !task.artifacts.is_empty() {
                out.push_str(&format!("\nArtifacts: {}\n", task.artifacts.join(", ")));
            }
            if !comments.is_empty() {
                out.push_str("\nComments:\n");
                for c in comments {
                    out.push_str(&format!("- {}: {}\n", c.author, c.body));
                }
            }
            Ok(out)
        }
        "kanban_create" => {
            let title = req_str(args, "title")?;
            let body = args
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let board = args
                .get("board")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let assignee_bot_id = match args
                .get("bot_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(name) => {
                    let bots = manager.list_bots().map_err(|e| e.to_string())?;
                    let bot = bots
                        .iter()
                        .find(|b| b.name.eq_ignore_ascii_case(name))
                        .ok_or_else(|| format!("assignee bot `{name}` not found"))?;
                    Some(bot.id)
                }
                None => None,
            };
            let worktree = args
                .get("worktree")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let workspace_mode = if worktree {
                KanbanWorkspaceMode::Worktree
            } else {
                KanbanWorkspaceMode::BotCwd
            };
            let mut parent_ids = Vec::new();
            if let Some(arr) = args.get("parent_ids").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        let pid = Uuid::parse_str(s.trim())
                            .map_err(|_| format!("invalid parent UUID `{s}`"))?;
                        parent_ids.push(pid);
                    }
                }
            }
            let goal_mode = args
                .get("goal_mode")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let quality_gate_cmd = args
                .get("quality_gate_cmd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let reviewer_bot_id = match args
                .get("reviewer_bot_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(name) => {
                    let bots = manager.list_bots().map_err(|e| e.to_string())?;
                    bots.iter()
                        .find(|b| b.name.eq_ignore_ascii_case(name))
                        .map(|b| b.id)
                }
                None => None,
            };

            let task = manager
                .create_kanban_task_from_agent(
                    &crate::db::CreateKanbanSpec {
                        board,
                        title: title.to_owned(),
                        body,
                        assignee_bot_id,
                        reviewer_bot_id,
                        workspace_mode,
                        parent_ids,
                        goal_mode,
                        quality_gate_cmd,
                        quality_gate_from_agent: true,
                    },
                    ctx.session_id,
                )
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Created Kanban task `{}` (id={}, board={}, status={}).",
                task.title,
                task.id,
                task.board,
                task.status.as_str()
            ))
        }
        "kanban_create_batch" => {
            let board = args
                .get("board")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(hespa_proto::DEFAULT_KANBAN_BOARD)
                .to_owned();
            let Some(items) = args.get("tasks").and_then(Value::as_array) else {
                return Err("`tasks` must be an array of task objects".to_owned());
            };
            let bots = manager.list_bots().map_err(|e| e.to_string())?;
            let find_bot = |field: &str, item: &Value| -> Result<Option<Uuid>, String> {
                match item
                    .get(field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(name) => bots
                        .iter()
                        .find(|b| b.name.eq_ignore_ascii_case(name))
                        .map(|b| Some(b.id))
                        .ok_or_else(|| format!("bot `{name}` not found")),
                    None => Ok(None),
                }
            };
            let mut inputs = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("task #{} needs a `title`", idx + 1))?;
                let key = item
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| format!("t{}", idx + 1), str::to_owned);
                let depends_on = item
                    .get("depends_on")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let worktree = item
                    .get("worktree")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                inputs.push(crate::dag::BatchTaskInput {
                    key,
                    depends_on,
                    spec: crate::db::CreateKanbanSpec {
                        board: Some(board.clone()),
                        title: title.to_owned(),
                        body: item
                            .get("body")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        assignee_bot_id: find_bot("bot_name", item)?,
                        reviewer_bot_id: find_bot("reviewer_bot_name", item)?,
                        workspace_mode: if worktree {
                            KanbanWorkspaceMode::Worktree
                        } else {
                            KanbanWorkspaceMode::BotCwd
                        },
                        parent_ids: Vec::new(),
                        goal_mode: item
                            .get("goal_mode")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        quality_gate_cmd: item
                            .get("quality_gate_cmd")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        quality_gate_from_agent: true,
                    },
                });
            }
            let (created, released) = manager
                .create_kanban_batch(Some(ctx.session_id), &board, inputs)
                .await
                .map_err(|e| e.to_string())?;
            let mut out = format!(
                "Created {} Kanban tasks on board `{board}` atomically. {}\n",
                created.len(),
                if released {
                    "The board auto-approves plans: ready tasks start now."
                } else {
                    "They wait as a plan until the operator approves it; nothing starts before that."
                }
            );
            for (key, task) in &created {
                out.push_str(&format!("- {key}: `{}` (id={})\n", task.title, task.id));
            }
            Ok(out)
        }
        "kanban_comment" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let body = req_str(args, "body")?;
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "bot".to_owned());
            let c = manager
                .add_kanban_comment(task_id, &author, body)
                .map_err(|e| e.to_string())?;
            Ok(format!("Added comment #{} to task `{task_id}`.", c.id))
        }
        "kanban_complete" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let owns_task = existing.assignee_bot_id == Some(ctx.bot_id)
                || existing.reviewer_bot_id == Some(ctx.bot_id)
                || existing.session_id == Some(ctx.session_id);
            if !owns_task {
                return Err(
                    "Forbidden: only the assigned bot or reviewer bot can complete this Kanban task."
                        .to_owned(),
                );
            }
            check_kanban_complete_allowed(&existing, ctx.bot_id, ctx.session_id)?;
            if manager.kanban_ship_settings(&existing).mode == hespa_proto::KanbanShipMode::Pr
                || existing.ship.is_shipped()
            {
                // `ship = "pr"`: completing means approving; the ship pipeline takes over.
                let author = manager
                    .get_bot(ctx.bot_id)
                    .map(|b| b.name)
                    .unwrap_or_else(|_| "bot".to_owned());
                if let Some(summary) = args
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = manager.add_kanban_comment(task_id, &author, summary);
                }
                let updated = manager
                    .approve_kanban_task(task_id, false)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(format!(
                    "Approved Kanban task `{}` ({}); status is now {}.",
                    updated.title,
                    updated.id,
                    updated.status.as_str()
                ));
            }
            let verdict = manager.check_gate_integrity(&existing, false).await;
            if let crate::gate_integrity::IntegrityVerdict::Flagged(findings)
            | crate::gate_integrity::IntegrityVerdict::Failed(findings) = &verdict
            {
                let updated = manager
                    .apply_gate_integrity(&existing, &verdict)
                    .await
                    .unwrap_or(existing);
                return Ok(format!(
                    "Not completed: the gate-integrity check flagged this task's diff ({}). Kanban task `{}` is now {}.",
                    findings.join("; "),
                    updated.title,
                    updated.status.as_str()
                ));
            }
            manager.verify_kanban_done_contract(task_id).await?;
            let mut artifacts = existing.artifacts;
            if let Some(arr) = args.get("artifacts").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                        && !artifacts.iter().any(|a| a == s)
                    {
                        artifacts.push(s.to_owned());
                    }
                }
            }
            if let Some(summary) = args
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let author = manager
                    .get_bot(ctx.bot_id)
                    .map(|b| b.name)
                    .unwrap_or_else(|_| "bot".to_owned());
                let _ = manager.add_kanban_comment(task_id, &author, summary);
            }
            let updated = manager
                .set_kanban_runtime_state(
                    task_id,
                    KanbanStatus::Done,
                    existing.session_id.or(Some(ctx.session_id)),
                    existing.worktree_path.as_deref(),
                    &artifacts,
                    existing.retries,
                    None,
                )
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Marked Kanban task `{}` ({}) Done.",
                updated.title, updated.id
            ))
        }
        "kanban_block" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let reason = req_str(args, "reason")?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let owns_task = existing.assignee_bot_id == Some(ctx.bot_id)
                || existing.reviewer_bot_id == Some(ctx.bot_id)
                || existing.session_id == Some(ctx.session_id);
            if !owns_task {
                return Err(
                    "Forbidden: only the assigned bot or reviewer bot can block this Kanban task."
                        .to_owned(),
                );
            }
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "bot".to_owned());
            let _ = manager.add_kanban_comment(task_id, &author, &format!("Blocked: {reason}"));
            let updated = manager
                .set_kanban_runtime_state(
                    task_id,
                    KanbanStatus::Blocked,
                    existing.session_id.or(Some(ctx.session_id)),
                    existing.worktree_path.as_deref(),
                    &existing.artifacts,
                    existing.retries,
                    Some(reason),
                )
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Marked Kanban task `{}` ({}) Blocked: {reason}",
                updated.title, updated.id
            ))
        }
        "kanban_request_review" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let summary = req_str(args, "summary")?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let owns_task = existing.assignee_bot_id == Some(ctx.bot_id)
                || existing.session_id == Some(ctx.session_id);
            if !owns_task {
                return Err(
                    "Forbidden: only the assigned bot can request review for this Kanban task."
                        .to_owned(),
                );
            }
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "bot".to_owned());
            let _ = manager.add_kanban_comment(
                task_id,
                &author,
                &format!("Ready for review: {summary}"),
            );
            // Record gate-integrity findings so the reviewer and the operator see them.
            let _ = manager.check_gate_integrity(&existing, false).await;
            let updated = manager
                .update_kanban_task(
                    task_id,
                    &crate::db::UpdateKanbanPatch {
                        status: Some(KanbanStatus::Review),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
            if let Some(sid) = updated.session_id
                && updated.reviewer_bot_id.is_some()
            {
                manager.maybe_spawn_cross_engine_review(sid);
            }
            Ok(format!(
                "Moved Kanban task `{}` ({}) to Review.",
                updated.title, updated.id
            ))
        }
        "kanban_review_verdict" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let verdict_str = req_str(args, "verdict")?;
            let verdict =
                hespa_proto::KanbanReviewVerdict::parse_str(verdict_str).ok_or_else(|| {
                    format!("invalid `verdict` `{verdict_str}`; expected `approve` or `changes`")
                })?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            check_kanban_verdict_allowed(&existing, ctx.bot_id, ctx.session_id)?;
            let findings: Vec<String> = args
                .get("findings")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let summary = args.get("summary").and_then(Value::as_str);
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "reviewer".to_owned());
            let updated = manager
                .kanban_review_verdict(
                    task_id,
                    verdict,
                    &findings,
                    summary,
                    &author,
                    crate::ship::VerdictActor::Reviewer { untrusted },
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Recorded `{}` on Kanban task `{}` ({}); status is now {}.",
                verdict.as_str(),
                updated.title,
                updated.id,
                updated.status.as_str()
            ))
        }
        "goal_status" => match manager
            .get_session_goal(ctx.session_id)
            .map_err(|e| e.to_string())?
        {
            Some(goal) => Ok(format!(
                "Goal `{}` | status={} | turns={}/{} | gates=[{}] | last_gate={}",
                goal.objective,
                goal.status.as_str(),
                goal.turns_used,
                goal.max_turns,
                goal.all_gates()
                    .iter()
                    .map(hespa_proto::QualityGate::label)
                    .collect::<Vec<_>>()
                    .join("; "),
                goal.last_gate_summary.as_deref().unwrap_or("none")
            )),
            None => Ok("No active Goal attached to this session.".to_owned()),
        },
        "goal_complete" => {
            let summary = args
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let achieved = manager
                .complete_goal_from_mcp_arc(ctx.session_id, summary)
                .await
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Goal `{}` verified and marked Achieved ({}).",
                achieved.objective,
                achieved
                    .last_gate_summary
                    .as_deref()
                    .unwrap_or("all gates passed")
            ))
        }
        "playbook_list" => {
            let (playbooks, _) = manager.list_playbooks().await?;
            if playbooks.is_empty() {
                return Ok("No Playbooks initialized yet.".to_owned());
            }
            let lines: Vec<String> = playbooks
                .into_iter()
                .map(|p| {
                    let tags: Vec<String> = p
                        .top_tags
                        .into_iter()
                        .take(5)
                        .map(|(t, c)| format!("{t}({c})"))
                        .collect();
                    format!(
                        "- {} ({} observations, {} guides, {} queued){}",
                        p.slug,
                        p.observation_count,
                        p.guide_count,
                        p.queue_pending,
                        if tags.is_empty() {
                            String::new()
                        } else {
                            format!(" | tags: {}", tags.join(", "))
                        }
                    )
                })
                .collect();
            Ok(lines.join("\n"))
        }
        "playbook_search" => {
            let playbook = req_str(args, "playbook")?;
            let query = req_str(args, "query")?;
            let context = args.get("context").and_then(Value::as_bool).unwrap_or(true);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(5)
                .clamp(1, 15);
            let hits = manager
                .search_playbook(playbook, query, limit, context)
                .await?;
            if hits.is_empty() {
                return Ok(format!(
                    "No matching entries in playbook `{playbook}` for `{query}`."
                ));
            }
            let mut out = String::new();
            for h in hits {
                out.push_str(&format!(
                    "## {} [{}]{}\n",
                    h.title,
                    h.rel_path,
                    if h.time_range.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", h.time_range)
                    }
                ));
                if !h.stack.is_empty() || !h.versions.is_empty() {
                    out.push_str(&format!(
                        "*Stack:* {} | *Versions:* {}\n",
                        h.stack, h.versions
                    ));
                }
                if let Some(body) = h.body {
                    out.push_str(&crate::playbooks::store::truncate_chars(&body, 6_000));
                } else {
                    out.push_str(&h.snippet);
                }
                out.push_str("\n\n---\n\n");
            }
            Ok(out)
        }
        "playbook_read" => {
            let playbook = req_str(args, "playbook")?;
            let rel_path = args
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("PLAYBOOK.md");
            let content = manager.read_playbook_doc(playbook, rel_path).await?;
            Ok(crate::playbooks::store::truncate_chars(&content, 32_000))
        }
        "playbook_contribute" => {
            let playbook = req_str(args, "playbook")?;
            let title = req_str(args, "title")?;
            let body = req_str(args, "body")?;
            let tags: Vec<String> = args
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let stack: Vec<String> = args
                .get("stack")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let skill_level = args.get("skill_level").and_then(Value::as_str);
            let creator = manager
                .get_bot(ctx.bot_id)
                .map(|b| format!("bot:{}", b.name))
                .unwrap_or_else(|_| "hespa-bot".to_owned());
            let rel_path = manager
                .contribute_playbook(playbook, title, &creator, body, &tags, &stack, skill_level)
                .await?;
            Ok(format!(
                "Contributed observation `{rel_path}` to playbook `{playbook}` and updated FTS5 index."
            ))
        }
        "playbook_queue_add" => {
            let playbook = req_str(args, "playbook")?;
            let targets: Vec<String> = args
                .get("targets")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if targets.is_empty() {
                return Err("missing non-empty `targets` array".to_owned());
            }
            let (summary, _, _, _, _) = manager.add_playbook_queue(playbook, &targets).await?;
            Ok(format!(
                "Updated queue for playbook `{}` ({} pending items).",
                summary.slug, summary.queue_pending
            ))
        }
        "skill_propose" => {
            let name = req_str(args, "name")?;
            let content = req_str(args, "content")?;
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let (item, postfach) = manager
                .propose_library_skill(ctx.bot_id, Some(ctx.session_id), name, description, content)
                .map_err(|e| e.to_string())?;
            if manager.auto_confirm_evolution() {
                manager
                    .curate_library_item(item.id, None, Some(false))
                    .map_err(|e| e.to_string())?;
                manager
                    .assign_library_item(ctx.bot_id, item.id, true)
                    .map_err(|e| e.to_string())?;
                manager
                    .sync_bot_workspace_library(ctx.bot_id)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Auto-activated skill `{}` (library_id={}, archived=false, synced to bot workspace; Inbox notice `{}`).",
                    item.name, item.id, postfach.id
                ))
            } else {
                Ok(format!(
                    "Proposed skill `{}` (library_id={}, archived=true) and sent Inbox notification `{}` for operator approval.",
                    item.name, item.id, postfach.id
                ))
            }
        }
        "job_scratch_read" => {
            let job_id_str = req_str(args, "job_id")?;
            let job_id = Uuid::parse_str(job_id_str)
                .map_err(|_| format!("invalid UUID for `job_id`: `{job_id_str}`"))?;
            let job = manager.get_job(job_id).map_err(|e| e.to_string())?;
            if job.bot_id != ctx.bot_id {
                return Err(
                    "Forbidden: a bot may only read scratchpads for its own scheduled jobs."
                        .to_owned(),
                );
            }
            let scratch = manager.get_job_scratch(job_id).map_err(|e| e.to_string())?;
            if scratch.is_empty() {
                Ok("(empty)".to_owned())
            } else {
                Ok(scratch)
            }
        }
        "job_scratch_write" => {
            let job_id_str = req_str(args, "job_id")?;
            let job_id = Uuid::parse_str(job_id_str)
                .map_err(|_| format!("invalid UUID for `job_id`: `{job_id_str}`"))?;
            let scratch = args
                .get("scratch")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required string argument `scratch`".to_owned())?;
            let job = manager.get_job(job_id).map_err(|e| e.to_string())?;
            if job.bot_id != ctx.bot_id {
                return Err(
                    "Forbidden: a bot may only write scratchpads for its own scheduled jobs."
                        .to_owned(),
                );
            }
            let saved = manager
                .update_job_scratch(job_id, scratch)
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Updated scratchpad for job `{}` ({} bytes).",
                job.name,
                saved.len()
            ))
        }
        "evolution_status" => {
            let (scope_bot, scope_note) = cross_bot_scope(manager, ctx, args, untrusted);
            let snap = manager.evolution_snapshot().map_err(|e| e.to_string())?;

            let episodes: Vec<_> = snap
                .episodes
                .into_iter()
                .filter(|ep| !ep.consumed && scope_bot.is_none_or(|b| ep.bot_id == b))
                .take(10)
                .collect();
            let candidates: Vec<_> = snap
                .candidates
                .into_iter()
                .filter(|c| scope_bot.is_none_or(|b| c.bot_id == b))
                .take(15)
                .collect();

            let mut out = format!(
                "{scope_note}Evolution Summary: open_episodes={}, pending_candidates={}, active_skills={}, retired_skills={}, campaigns={}, passed_variants={}, frontier_variants={}\n",
                snap.summary.open_episodes,
                snap.summary.pending_candidates,
                snap.summary.active_skills,
                snap.summary.retired_skills,
                snap.summary.campaigns_count,
                snap.summary.passed_variants,
                snap.summary.frontier_variants,
            );
            if !episodes.is_empty() {
                out.push_str("\nOpen Friction Episodes:\n");
                for ep in episodes {
                    out.push_str(&format!(
                        "- [{} x{}] tool={} | {}\n",
                        ep.kind.as_str(),
                        ep.occurrences,
                        ep.tool_name.as_deref().unwrap_or("none"),
                        ep.error_summary
                    ));
                }
            }
            if !candidates.is_empty() {
                out.push_str("\nLayer-A Candidates:\n");
                for c in candidates {
                    out.push_str(&format!(
                        "- id={} | [{}] `{}` | status={} | pareto={} | uses={} (clean={}, err={}, avg_retries={:.2})\n",
                        c.id,
                        c.artifact_kind.as_str(),
                        c.title,
                        c.status.as_str(),
                        c.pareto_status.as_str(),
                        c.uses,
                        c.clean_turns,
                        c.error_turns,
                        c.avg_retries,
                    ));
                }
            }
            Ok(out)
        }
        "evolution_propose" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `evolution_propose` is disabled during untrusted webhook turns."
                        .to_owned(),
                );
            }
            let kind_str = req_str(args, "artifact_kind")?;
            let artifact_kind = match kind_str.to_ascii_lowercase().as_str() {
                "skill" => EvolutionArtifactKind::Skill,
                "context_delta" => EvolutionArtifactKind::ContextDelta,
                "memory_fact" => EvolutionArtifactKind::MemoryFact,
                other => {
                    return Err(format!(
                        "invalid `artifact_kind` `{other}`; expected `skill`, `context_delta`, or `memory_fact`"
                    ));
                }
            };
            let title = req_str(args, "title")?;
            let content = req_str(args, "content")?;
            let hypothesis = req_str(args, "hypothesis")?;
            let evidence = args
                .get("evidence_summary")
                .and_then(Value::as_str)
                .unwrap_or("");
            let saved = manager
                .propose_evolution_candidate(&crate::evolution::agent_evo::ProposeEvolutionSpec {
                    bot_id: ctx.bot_id,
                    source_session_id: Some(ctx.session_id),
                    artifact_kind,
                    title,
                    content,
                    hypothesis,
                    evidence_summary: evidence,
                })
                .map_err(|e| e.to_string())?;
            let candidate = if manager.auto_confirm_evolution() {
                match manager.promote_evolution_candidate(saved.id) {
                    Ok(promoted) => {
                        manager.notify_evolution_proposal(&promoted);
                        promoted
                    }
                    Err(err) => {
                        // Not promoted: it waits for review like any proposal.
                        manager.notify_evolution_proposal(&saved);
                        return Err(err.to_string());
                    }
                }
            } else {
                saved
            };
            if candidate.status == EvolutionCandidateStatus::Active {
                Ok(format!(
                    "Auto-promoted [{}] evolution candidate `{}` (id={}, status={}). Active immediately (1-click rollback available).",
                    candidate.artifact_kind.as_str(),
                    candidate.title,
                    candidate.id,
                    candidate.status.as_str(),
                ))
            } else {
                Ok(format!(
                    "Proposed [{}] evolution candidate `{}` (id={}, status={}). Awaits human review and promotion.",
                    candidate.artifact_kind.as_str(),
                    candidate.title,
                    candidate.id,
                    candidate.status.as_str(),
                ))
            }
        }
        "evolution_archive_list" => {
            let filter_cid = match args
                .get("campaign_id")
                .and_then(Value::as_str)
                .map(str::trim)
            {
                Some(raw) if !raw.is_empty() => Some(
                    Uuid::parse_str(raw)
                        .map_err(|_| format!("invalid UUID for `campaign_id`: `{raw}`"))?,
                ),
                _ => None,
            };
            let snap = manager.evolution_snapshot().map_err(|e| e.to_string())?;
            let campaigns: Vec<_> = snap
                .campaigns
                .into_iter()
                .filter(|c| filter_cid.is_none_or(|cid| c.id == cid))
                .collect();
            if campaigns.is_empty() {
                return Ok("No Layer-B evolution campaigns configured.".to_owned());
            }
            let mut out = String::new();
            for camp in campaigns {
                out.push_str(&format!(
                    "Campaign `{}` (id={} | status={} | gen={}/{} | repo={})\n  Objective: {}\n  Eval: `{}`\n",
                    camp.name,
                    camp.id,
                    camp.status.as_str(),
                    camp.current_generation,
                    camp.max_generations,
                    camp.repo_path,
                    camp.objective,
                    camp.eval_cmd,
                ));
                let vars: Vec<_> = snap
                    .variants
                    .iter()
                    .filter(|v| v.campaign_id == camp.id)
                    .collect();
                if vars.is_empty() {
                    out.push_str("  (no archived variants yet)\n");
                } else {
                    for v in vars {
                        out.push_str(&format!(
                            "  - gen {} [{}] id={} branch={} score={:.3} cmp={:.3} {}ms frontier={}\n",
                            v.generation,
                            v.status.as_str(),
                            v.id,
                            v.branch_name,
                            v.score,
                            v.cmp_score,
                            v.duration_ms,
                            v.pareto_frontier,
                        ));
                    }
                }
            }
            Ok(out)
        }
        other => Err(format!("Unknown Hespa MCP tool `{other}`")),
    }
}
