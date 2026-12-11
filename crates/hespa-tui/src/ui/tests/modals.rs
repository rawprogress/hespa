use super::*;

#[test]
fn renders_hosts_knowledge_and_quota_modals_and_attachment_pills() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.attach_image_path("/tmp/screenshot.png").unwrap();
    state.attach_path("/tmp/report.pdf").unwrap();

    let with_pill = render_to_string(110, 32, &state);
    assert!(with_pill.contains("🖼"));
    assert!(with_pill.contains("screenshot.png"));
    assert!(with_pill.contains("📎"));
    assert!(with_pill.contains("report.pdf"));
    assert!(
        !with_pill.contains("📎 📎"),
        "must not double-render attachment icon"
    );
    assert!(
        !with_pill.contains("📎 🖼"),
        "must not prepend paperclip before image icon"
    );
    assert!(with_pill.contains("[×]"));

    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::Browse,
    };
    let hosts_out = render_to_string(110, 32, &state);
    assert!(hosts_out.contains("Hosts"));
    assert!(hosts_out.contains("studio-m4"));
    assert!(hosts_out.contains("[connected]"));
    assert!(hosts_out.contains("hetzner-eu"));
    assert!(hosts_out.contains("[offline]"));
    assert!(hosts_out.contains("builder"));

    state.modal = Modal::Knowledge {
        query: String::new(),
        selected: 0,
        scroll: 0,
        mode: crate::app::KnowledgeModalMode::Browse,
    };
    let knowledge_out = render_to_string(110, 32, &state);
    assert!(knowledge_out.contains("Knowledge"));
    assert!(knowledge_out.contains("architecture.md"));
    assert!(knowledge_out.contains("Hespa Architecture"));
    assert!(knowledge_out.contains("vault:Projects"));

    // Vault notes render read-only.
    let vault_idx = state
        .knowledge_docs
        .iter()
        .position(|d| d.name.starts_with("vault:"))
        .unwrap();
    state.modal = Modal::Knowledge {
        query: String::new(),
        selected: vault_idx,
        scroll: 0,
        mode: crate::app::KnowledgeModalMode::Browse,
    };
    let vault_out = render_to_string(110, 32, &state);
    assert!(vault_out.contains("· read-only"), "{vault_out}");
    assert!(vault_out.contains("NAS backups"));

    state.modal = Modal::Quota;
    let quota_out = render_to_string(110, 40, &state);
    assert!(quota_out.contains("Quota"));
    assert!(quota_out.contains("Engine limits"), "{quota_out}");
    assert!(quota_out.contains("Claude Code"), "{quota_out}");
    assert!(quota_out.contains("Opus weekly"), "{quota_out}");
    assert!(quota_out.contains("Codex CLI (plus)"), "{quota_out}");
    assert!(quota_out.contains("near limit"), "{quota_out}");
    assert!(quota_out.contains("Gemini Models weekly"), "{quota_out}");
    assert!(
        quota_out.contains("not reported by this engine"),
        "{quota_out}"
    );
    assert!(quota_out.contains("resets "), "{quota_out}");
    assert!(quota_out.contains("24%"));
    assert!(quota_out.contains("89.2%"));
    assert!(quota_out.contains("$0.1425"));
    assert!(quota_out.contains("architect"));

    for view in [&with_pill, &hosts_out, &knowledge_out, &quota_out] {
        assert_clean_macos_ui(view);
    }
}

#[test]
fn renders_edit_bot_inbox_jobs_and_help_modals_clean_macos() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    assert!(state.open_edit_bot_modal());
    let edit_out = render_to_string(110, 32, &state);
    assert!(edit_out.contains("Edit Bot"));
    assert!(edit_out.contains("Claude Code"));
    assert!(edit_out.contains("Principal Rust systems engineer"));

    state.modal = Modal::Postfach { selected: 0 };
    let inbox_out = render_to_string(110, 34, &state);
    assert!(inbox_out.contains("Inbox"));
    assert!(inbox_out.contains("PROPOSALS"));
    assert!(inbox_out.contains("SQLite FTS5 benchmark finished"));

    state.modal = Modal::Jobs {
        selected: 0,
        mode: crate::app::JobsModalMode::Browse,
    };
    let jobs_out = render_to_string(110, 32, &state);
    assert!(jobs_out.contains("Jobs"));
    assert!(jobs_out.contains("repo-heartbeat"));
    assert!(jobs_out.contains("pre-check"));

    state.modal = Modal::Help;
    let help_out = render_to_string(110, 34, &state);
    assert!(help_out.contains("Keybindings"));
    assert!(help_out.contains("Ctrl+L / Ctrl+G"));
    assert!(help_out.contains("Shift+Tab"));
    assert!(help_out.contains("y / a / n"));
    assert!(help_out.contains("/goal /loop"));
    assert!(help_out.contains("/kanban /hooks"));
    assert!(help_out.contains("/worktree"));

    for view in [&edit_out, &inbox_out, &jobs_out, &help_out] {
        assert_clean_macos_ui(view);
    }
}

#[test]
fn renders_v03_memory_audit_rooms_rewind_diff_create_job_and_library_modals_clean() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    state.modal = Modal::Memory {
        query: String::new(),
        selected: 0,
        include_invalidated: true,
        mode: MemoryModalMode::Browse,
    };
    let mem_out = render_to_string(120, 34, &state);
    assert!(mem_out.contains("Memory"));
    assert!(mem_out.contains("active 3"));
    assert!(mem_out.contains("confirmed 2"));
    assert!(mem_out.contains("inferred 1"));
    assert!(mem_out.contains("invalidated 1"));
    assert!(mem_out.contains("hespa · protocol_version → v4"));
    assert!(mem_out.contains("[old]"));

    state.modal = Modal::Memory {
        query: String::new(),
        selected: 0,
        include_invalidated: false,
        mode: MemoryModalMode::Remember {
            subject: "user".to_owned(),
            predicate: "theme".to_owned(),
            object: "neutral".to_owned(),
            field: 2,
            scope: None,
        },
    };
    let mem_form = render_to_string(120, 34, &state);
    assert!(mem_form.contains("+ Remember"));
    assert!(mem_form.contains("Subject"));
    assert!(mem_form.contains("Shared across all bots"));
    assert!(mem_form.contains("Predicate"));
    assert!(mem_form.contains("Object"));

    state.modal = Modal::Audit { selected: 0 };
    let audit_out = render_to_string(120, 34, &state);
    assert!(audit_out.contains("Audit"));
    assert!(audit_out.contains("tool_call"));
    assert!(audit_out.contains("memory_write"));
    assert!(audit_out.contains("worktree_merge"));

    state.modal = Modal::Rooms {
        selected: 0,
        input: "@ops ping".to_owned(),
        mode: RoomsModalMode::Chat,
    };
    let room_out = render_to_string(120, 34, &state);
    assert!(room_out.contains("Rooms"));
    assert!(room_out.contains("#architecture"));
    assert!(room_out.contains("@architect"));
    assert!(room_out.contains("@ops ping"));

    state.modal = Modal::Rooms {
        selected: 0,
        input: String::new(),
        mode: RoomsModalMode::Create {
            name: "incident".to_owned(),
            selected_bots: vec![state.bots[0].id],
            bot_cursor: 0,
            focus_bots: true,
        },
    };
    let room_create = render_to_string(120, 34, &state);
    assert!(room_create.contains("New War-Room"));
    assert!(room_create.contains("[✓]"));

    state.modal = Modal::Checkpoints { selected: 0 };
    let rewind_out = render_to_string(120, 34, &state);
    assert!(rewind_out.contains("Rewind"));
    assert!(rewind_out.contains("a3f9c12"));
    assert!(rewind_out.contains("After Edit server.rs"));
    assert!(rewind_out.contains("[stash]"));

    state.modal = Modal::DiffView {
        session_id: state.selected_session_id.unwrap(),
        task_id: None,
        title: "sqlite-fts5-bench".to_owned(),
        diff: "@@ -1,2 +1,2 @@\n-old_call()\n+new_call()".to_owned(),
        scroll: 0,
        selected_file: 0,
        typing_comment: false,
        comment_input: String::new(),
    };
    let diff_out = render_to_string(120, 34, &state);
    assert!(diff_out.contains("Diff"));
    assert!(diff_out.contains("+new_call()"));
    assert!(diff_out.contains("-old_call()"));
    assert!(diff_out.contains("p PR"));
    assert!(diff_out.contains("v seen"));
    assert!(diff_out.contains("r rebase-merge"));
    assert!(diff_out.contains("m merge"));
    assert!(diff_out.contains("d discard"));

    state.modal = Modal::CreateJob {
        editing_job_id: None,
        name: "nightly-audit".to_owned(),
        kind_idx: 1,
        spec: "1800".to_owned(),
        pre_check_cmd: "git status --porcelain".to_owned(),
        prompt: "Run checks".to_owned(),
        action_idx: 0,
        action_arg: String::new(),
        backup_keep_last: Some(7),
        delivery_idx: 0,
        use_local_tz: true,
        active_hours: String::new(),
        deliver_to: "inbox, telegram:42".to_owned(),
        timezone: "Europe/Berlin".to_owned(),
        field: 1,
    };
    let create_job_out = render_to_string(120, 34, &state);
    assert!(create_job_out.contains("New Job"));
    assert!(create_job_out.contains("◀ heartbeat ▶"));
    assert!(create_job_out.contains("git status --porcelain"));
    assert!(create_job_out.contains("Deliver To"));
    assert!(create_job_out.contains("telegram:42"));
    assert!(create_job_out.contains("Europe/Berlin"));

    // Focusing Deliver To lists every delivery target, the new channels included.
    if let Modal::CreateJob { field, .. } = &mut state.modal {
        *field = 9;
    }
    let deliver_help = render_to_string(120, 34, &state);
    for needle in [
        "telegram[:chat]",
        "matrix[:room]",
        "signal[:number]",
        "email[:address]",
        "Europe/Berlin",
        "Esc back",
    ] {
        assert!(deliver_help.contains(needle), "missing `{needle}`");
    }

    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Browse,
    };
    let lib_out = render_to_string(120, 34, &state);
    assert!(lib_out.contains("Library"));
    assert!(lib_out.contains("[✓]"));
    assert!(lib_out.contains("rust-strict"));
    assert!(lib_out.contains("c catalog"));

    for view in [
        &mem_out,
        &mem_form,
        &audit_out,
        &room_out,
        &room_create,
        &rewind_out,
        &diff_out,
        &create_job_out,
        &lib_out,
    ] {
        assert_clean_macos_ui(view);
    }
}

#[test]
fn renders_v04_goal_loop_dock_deliverables_btw_kanban_hooks_and_at_ref_popup_clean() {
    use chrono::Duration as ChronoDuration;
    use hespa_proto::{
        ContextRefSuggestion, DeliverableFile, DeliverableKind, GoalContract, GoalStatus,
        HookEvent, LoopStatus, SessionGoal, SessionLoop,
    };

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let now = Utc::now();

    state.goals_by_session.insert(
        sid,
        SessionGoal {
            id: Uuid::new_v4(),
            session_id: sid,
            objective: "Keep all workspace tests green".to_owned(),
            contract: GoalContract::default(),
            subgoals: Vec::new(),
            quality_gates: vec!["cargo test --workspace".to_owned()],
            staged_gates: Vec::new(),
            max_turns: 15,
            turns_used: 3,
            status: GoalStatus::Active,
            last_gate_summary: None,
            created_at: now,
            updated_at: now,
        },
    );
    state.loops_by_session.insert(
        sid,
        SessionLoop {
            id: Uuid::new_v4(),
            session_id: sid,
            prompt: "Poll deployment health".to_owned(),
            interval_secs: Some(300),
            current_delay_secs: 300,
            max_ticks: 20,
            ticks_fired: 4,
            next_run_at: now + ChronoDuration::seconds(120),
            status: LoopStatus::Active,
            last_reply_hash: None,
            created_at: now,
            updated_at: now,
        },
    );
    let evs = state.events_by_session.entry(sid).or_default();
    evs.push(SessionEvent {
        seq: 9,
        session_id: sid,
        ts: now,
        payload: EventPayload::GoalStatusChanged {
            status: GoalStatus::Active,
            turns_used: 3,
            max_turns: 15,
            detail: "quality gate passed".to_owned(),
        },
    });
    evs.push(SessionEvent {
        seq: 10,
        session_id: sid,
        ts: now,
        payload: EventPayload::LoopTick {
            tick: 4,
            max_ticks: 20,
            detail: "healthy".to_owned(),
        },
    });
    evs.push(SessionEvent {
        seq: 11,
        session_id: sid,
        ts: now,
        payload: EventPayload::Deliverables {
            files: vec![DeliverableFile {
                id: "deliv-1".to_owned(),
                path: "/tmp/report.pdf".to_owned(),
                filename: "report.pdf".to_owned(),
                kind: DeliverableKind::Document,
                mime_type: "application/pdf".to_owned(),
                size_bytes: 12_800,
            }],
        },
    });

    let dock_out = render_to_string(124, 42, &state);
    assert!(dock_out.contains("GOAL"));
    assert!(dock_out.contains("Keep all workspace tests green"));
    assert!(dock_out.contains("3/15 · 1 gates"));
    assert!(dock_out.contains("LOOP"));
    assert!(dock_out.contains("Poll deployment health"));
    assert!(dock_out.contains("every 5m · 4/20"));
    assert!(dock_out.contains("Goal active (3/15) · quality gate passed"));
    assert!(dock_out.contains("Loop tick 4/20 · healthy"));
    assert!(dock_out.contains("[DOC] report.pdf · 12.5 KB"));
    assert_clean_macos_ui(&dock_out);

    state.focus = Focus::Composer;
    state.context_ref_suggestions = vec![ContextRefSuggestion {
        token: "@file:src/lib.rs".to_owned(),
        label: "src/lib.rs".to_owned(),
        kind: "file".to_owned(),
    }];
    state.composer_set("Inspect @");
    let at_out = render_to_string(124, 34, &state);
    assert!(at_out.contains("Context (@)"));
    assert!(at_out.contains("@diff"));
    assert!(at_out.contains("@staged"));
    assert!(at_out.contains("@file:src/lib.rs"));
    assert_clean_macos_ui(&at_out);
    state.composer_clear();

    state.btw_overlay = Some(crate::app::BtwOverlay {
        question: "What port does daemon use?".to_owned(),
        answer: "Default loopback port is 7420.".to_owned(),
        error: None,
    });
    let btw_out = render_to_string(120, 34, &state);
    assert!(btw_out.contains("Side Answer (/btw)"));
    assert!(btw_out.contains("Default loopback port is 7420."));
    assert_clean_macos_ui(&btw_out);
    state.btw_overlay = None;

    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: crate::app::KanbanModalMode::Browse,
    };
    let kb_browse = render_to_string(140, 34, &state);
    assert!(kb_browse.contains("Kanban Board"));
    assert!(kb_browse.contains("all boards · 8 open"));
    // Multi-column architectural Kanban headers on wide terminal
    assert!(kb_browse.contains("TODO"));
    assert!(kb_browse.contains("READY"));
    assert!(kb_browse.contains("RUNNING"));
    // Six columns while the demo epic plan holds planned tasks: Review shortens to `REV`.
    assert!(kb_browse.contains("REV 1"));
    assert!(kb_browse.contains("DONE"));
    assert!(kb_browse.contains("PLANNED"));
    assert!(kb_browse.contains("Plan pending approval · default · 2 tasks"));
    assert_clean_macos_ui(&kb_browse);

    let first_task_id = state.kanban_tasks[0].id;
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: crate::app::KanbanModalMode::Detail {
            task_id: first_task_id,
            comment_input: String::new(),
            input_mode: crate::app::KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    let kb_detail = render_to_string(124, 34, &state);
    assert!(kb_detail.contains("COMMENTS"));
    assert!(kb_detail.contains("All 7 protocol v5 serde roundtrip tests passed."));
    assert_clean_macos_ui(&kb_detail);

    state.modal = Modal::Hooks {
        selected: 0,
        mode: crate::app::HooksModalMode::Browse,
    };
    let hooks_browse = render_to_string(124, 34, &state);
    assert!(hooks_browse.contains("Hooks"));
    assert!(hooks_browse.contains("Block destructive Bash"));
    assert!(hooks_browse.contains("Goal & Kanban webhook"));
    assert_clean_macos_ui(&hooks_browse);

    state.modal = Modal::Hooks {
        selected: 0,
        mode: crate::app::HooksModalMode::Create {
            name: "audit-hook".to_owned(),
            is_webhook: true,
            command_or_url: "https://example.ts.net/hook".to_owned(),
            secret_env: "HOOK_SECRET".to_owned(),
            events: vec![HookEvent::TurnEnd],
            event_cursor: 0,
            field: 3,
            fail_open: false,
        },
    };
    let hooks_create = render_to_string(124, 34, &state);
    assert!(hooks_create.contains("New Event Hook"));
    assert!(hooks_create.contains("Secret Env"));
    assert!(hooks_create.contains("HOOK_SECRET"));
    assert_clean_macos_ui(&hooks_create);

    // Native Multi-Media AI Playbooks modal (Handbook, Guides, Observations, Search, Ingest)
    state.modal = Modal::Playbooks {
        tab: crate::app::PlaybookModalTab::Handbook,
        selected_row: 0,
        scroll: 0,
        mode: crate::app::PlaybookModalMode::Browse,
    };
    let pb_handbook = render_to_string(132, 34, &state);
    assert!(pb_handbook.contains("AI Playbooks"));
    assert!(pb_handbook.contains("PLAYBOOKS"));
    assert!(pb_handbook.contains("rust"));
    assert!(pb_handbook.contains("Core Principles"));
    assert_clean_macos_ui(&pb_handbook);

    state.modal = Modal::Playbooks {
        tab: crate::app::PlaybookModalTab::Observations,
        selected_row: 0,
        scroll: 0,
        mode: crate::app::PlaybookModalMode::Browse,
    };
    let pb_obs = render_to_string(132, 34, &state);
    assert!(pb_obs.contains("Tokio Concurrency"));
    assert!(pb_obs.contains("SQLite WAL"));
    assert_clean_macos_ui(&pb_obs);

    state.modal = Modal::Playbooks {
        tab: crate::app::PlaybookModalTab::Ingest,
        selected_row: 0,
        scroll: 0,
        mode: crate::app::PlaybookModalMode::Browse,
    };
    let pb_ingest = render_to_string(132, 34, &state);
    assert!(pb_ingest.contains("Pending Batch Queue"));
    assert!(pb_ingest.contains("yt-dlp=ready"));
    assert_clean_macos_ui(&pb_ingest);

    // Plan Epic DAG modal inside Kanban
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: crate::app::KanbanModalMode::PlanEpic {
            spec: "Add OAuth2 PKCE".to_owned(),
            coder_idx: 1,
            reviewer_idx: 0,
            ship_idx: 1,
            auto_merge_idx: 2,
            auto_approve_idx: 1,
            field: 0,
        },
    };
    let epic_out = render_to_string(124, 34, &state);
    assert!(epic_out.contains("Plan Epic"));
    assert!(epic_out.contains("Add OAuth2 PKCE"));
    assert!(epic_out.contains("Ship"));
    assert!(epic_out.contains("pr (push + pull request)"));
    assert!(epic_out.contains("Auto-merge"));
    assert!(epic_out.contains("off"));
    assert_clean_macos_ui(&epic_out);
}

#[test]
fn renders_all_six_v04_parity_surfaces_clean_macos() {
    use crate::app::{JobsModalMode, KanbanModalMode};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    // 1. Bot Container Sandbox badge in header + Sandbox/Network selectors in EditBot
    let main_out = render_to_string(130, 36, &state);
    assert!(
        main_out.contains("docker · net:off"),
        "header must show sandbox badge:\n{main_out}"
    );
    assert_clean_macos_ui(&main_out);

    assert!(state.open_edit_bot_modal());
    let edit_out = render_to_string(120, 34, &state);
    assert!(edit_out.contains("Sandbox"));
    assert!(edit_out.contains("◀ docker ▶"));
    assert!(edit_out.contains("Network"));
    assert!(edit_out.contains("none (--network none)"));
    assert_clean_macos_ui(&edit_out);

    // 2. Channel DM Pairing Codes inside Inbox (Modal::Postfach)
    state.modal = Modal::Postfach { selected: 0 };
    let inbox_out = render_to_string(120, 34, &state);
    assert!(inbox_out.contains("PAIRING REQUESTS"));
    assert!(inbox_out.contains("[telegram]"));
    assert!(inbox_out.contains("HESPA7K2"));
    assert!(inbox_out.contains("Alex Chen"));
    assert!(inbox_out.contains("left"));
    assert_clean_macos_ui(&inbox_out);

    // 3. Portable agentskills.io Library badges + Install sub-mode
    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Browse,
    };
    let lib_out = render_to_string(132, 34, &state);
    assert!(lib_out.contains("★"));
    assert!(lib_out.contains("[eligible]"));
    assert!(lib_out.contains("[missing: bin:journalctl]"));
    assert!(lib_out.contains("14×"));
    assert!(lib_out.contains("i install"));
    assert_clean_macos_ui(&lib_out);

    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Install {
            source_url: "https://agentskills.io/skills/demo/SKILL.md".to_owned(),
            pinned_sha: "abc1234".to_owned(),
            field: 0,
        },
    };
    let install_out = render_to_string(120, 34, &state);
    assert!(install_out.contains("Install Portable Skill"));
    assert!(install_out.contains("Source URL"));
    assert!(install_out.contains("Pinned SHA"));
    assert_clean_macos_ui(&install_out);

    // Curated catalog tab: availability, missing requirements and setup details.
    state.modal = Modal::Library {
        selected: 0,
        mode: LibraryModalMode::Catalog { selected: 0 },
    };
    let catalog_out = render_to_string(140, 40, &state);
    assert!(catalog_out.contains("Catalog"));
    assert!(catalog_out.contains("ready on this host"));
    assert!(catalog_out.contains("GitHub"));
    assert!(catalog_out.contains("Playwright browser"));
    assert!(catalog_out.contains("Home Assistant"));
    assert!(catalog_out.contains("IMAP/SMTP mail"));
    assert!(catalog_out.contains("missing"));
    assert!(catalog_out.contains("Install"));
    assert!(catalog_out.contains("github-mcp-server"));
    assert!(catalog_out.contains("Enter add to library"));
    assert_clean_macos_ui(&catalog_out);

    // Recipe gallery dialog (onboarding step 3 / `/recipes`).
    state.open_recipe_gallery(Some("main".to_owned()));
    if let Modal::RecipeGallery { picked, .. } = &mut state.modal {
        picked[0] = true;
    }
    let gallery_out = render_to_string(120, 34, &state);
    assert!(gallery_out.contains("Routine recipes"));
    assert!(gallery_out.contains("Step 3 of 3"));
    assert!(gallery_out.contains("[✓] Morning briefing"));
    assert!(gallery_out.contains("CI triage"));
    assert!(gallery_out.contains("Dependency audit"));
    assert!(gallery_out.contains("PR review via webhook"));
    assert!(gallery_out.contains("Home-server checks"));
    assert!(gallery_out.contains("Space pick"));
    assert_clean_macos_ui(&gallery_out);

    // 4. Kanban CI Completion Contracts on board, detail & Contract prompt
    let kb_id = state.kanban_tasks[0].id;
    state.modal = Modal::Kanban {
        status_filter: Some(hespa_proto::KanbanStatus::Running),
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let kb_list_out = render_to_string(132, 34, &state);
    assert!(kb_list_out.contains("CI: acme/hespa-harness"));
    assert_clean_macos_ui(&kb_list_out);

    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id: kb_id,
            comment_input: String::new(),
            input_mode: crate::app::KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    let kb_detail_out = render_to_string(132, 34, &state);
    assert!(kb_detail_out.contains("CI: acme/hespa-harness"));
    assert!(kb_detail_out.contains("g CI contract"));
    assert_clean_macos_ui(&kb_detail_out);

    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Contract {
            task_id: kb_id,
            input: "acme/hespa-harness".to_owned(),
        },
    };
    let kb_contract_out = render_to_string(120, 34, &state);
    assert!(kb_contract_out.contains("CI Completion Contract"));
    assert!(kb_contract_out.contains("CI Repo"));
    assert_clean_macos_ui(&kb_contract_out);

    // 5. Per-Job Private Scratchpad in Modal::Jobs
    let job_id = state.jobs[0].id;
    state.modal = Modal::Jobs {
        selected: 0,
        mode: JobsModalMode::Browse,
    };
    let jobs_out = render_to_string(124, 34, &state);
    assert!(jobs_out.contains("scratch"));
    assert!(jobs_out.contains("s scratchpad"));
    assert_clean_macos_ui(&jobs_out);

    state.modal = Modal::Jobs {
        selected: 0,
        mode: JobsModalMode::Scratchpad {
            job_id,
            job_name: "repo-heartbeat".to_owned(),
            content: "Last check: green".to_owned(),
            loading: false,
        },
    };
    let scratch_out = render_to_string(120, 34, &state);
    assert!(scratch_out.contains("Scratchpad · repo-heartbeat"));
    assert!(scratch_out.contains("Last check: green"));
    assert!(scratch_out.contains("65536 B"));
    assert_clean_macos_ui(&scratch_out);

    // 6. Remote Host Auth badge, AddHost Auth Env & SetAuth prompt
    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::Browse,
    };
    let hosts_out = render_to_string(132, 34, &state);
    assert!(hosts_out.contains("[auth: HESPA_STUDIO_TOKEN]"));
    assert!(hosts_out.contains("t auth"));
    assert_clean_macos_ui(&hosts_out);

    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::AddHost {
            name: "edge".to_owned(),
            ws_url: "ws://edge.ts.net:7420/ws".to_owned(),
            tailscale_name: "edge.ts.net".to_owned(),
            auth_token_env: "HESPA_EDGE_TOKEN".to_owned(),
            field: 3,
        },
    };
    let add_host_out = render_to_string(120, 34, &state);
    assert!(add_host_out.contains("Auth Env"));
    assert!(add_host_out.contains("HESPA_EDGE_TOKEN"));
    assert_clean_macos_ui(&add_host_out);

    state.modal = Modal::Hosts {
        selected: 0,
        mode: HostsModalMode::SetAuth {
            host_id: state.hosts[0].id,
            host_name: "studio-m4".to_owned(),
            auth_token_env: "HESPA_STUDIO_TOKEN".to_owned(),
        },
    };
    let set_auth_out = render_to_string(120, 34, &state);
    assert!(set_auth_out.contains("Remote Host Auth — studio-m4"));
    assert!(set_auth_out.contains("HESPA_STUDIO_TOKEN"));
    assert_clean_macos_ui(&set_auth_out);
}

#[test]
fn renders_evolution_modal_all_three_tabs_and_new_campaign_form_clean() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    // Tab 1: Skills & Context
    state.modal = Modal::Evolution {
        tab: crate::app::EvolutionTab::Skills,
        selected: 0,
        creating: false,
        name: String::new(),
        objective: String::new(),
        eval_cmd: String::new(),
        protected_paths: String::new(),
        focus: 0,
    };
    let skills_out = render_to_string(124, 34, &state);
    assert!(skills_out.contains("Evolution"));
    assert!(skills_out.contains("1 Skills & Context"));
    assert!(skills_out.contains("2 Code Archive"));
    assert!(skills_out.contains("3 Friction Traces"));
    assert!(skills_out.contains("rust-async-lock-hygiene"));
    assert!(skills_out.contains("FRONTIER"));
    assert!(skills_out.contains("92% clean"));
    assert!(skills_out.contains("Mined from 3"));
    assert!(skills_out.contains("gate_failure_recovery"));
    assert_clean_macos_ui(&skills_out);

    // Tab 2: Code Archive (campaign + variants with HGM CMP scores)
    state.modal = Modal::Evolution {
        tab: crate::app::EvolutionTab::Archive,
        selected: 1,
        creating: false,
        name: String::new(),
        objective: String::new(),
        eval_cmd: String::new(),
        protected_paths: String::new(),
        focus: 0,
    };
    let archive_out = render_to_string(124, 34, &state);
    assert!(archive_out.contains("fts5-query-latency"));
    assert!(archive_out.contains("hespa/evo/fts5-gen-2"));
    assert!(archive_out.contains("CMP 0.96"));
    assert!(archive_out.contains("FRONTIER"));
    assert!(archive_out.contains("HGM CMP 0.960"));
    assert_clean_macos_ui(&archive_out);

    // Tab 2 with inline New Campaign form open
    state.modal = Modal::Evolution {
        tab: crate::app::EvolutionTab::Archive,
        selected: 0,
        creating: true,
        name: "parser-speed".to_owned(),
        objective: "Speed up markdown parser".to_owned(),
        eval_cmd: "cargo test -p hespa-tui".to_owned(),
        protected_paths: "tests/".to_owned(),
        focus: 2,
    };
    let form_out = render_to_string(124, 34, &state);
    assert!(form_out.contains("NEW LAYER-B CODE EVOLUTION CAMPAIGN"));
    assert!(form_out.contains("parser-speed"));
    assert!(form_out.contains("cargo test -p hespa-tui"));
    assert_clean_macos_ui(&form_out);

    // Tab 3: Friction Traces
    state.modal = Modal::Evolution {
        tab: crate::app::EvolutionTab::Friction,
        selected: 0,
        creating: false,
        name: String::new(),
        objective: String::new(),
        eval_cmd: String::new(),
        protected_paths: String::new(),
        focus: 0,
    };
    let friction_out = render_to_string(124, 34, &state);
    assert!(friction_out.contains("gate_failure_recovery"));
    assert!(friction_out.contains("clippy-await-holding-lock"));
    assert!(friction_out.contains("OBSERVED RECOVERY"));
    assert_clean_macos_ui(&friction_out);
}

#[test]
fn renders_routines_modal_with_badges_run_history_presets_and_edit_form() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    // 1. Browse mode shows Action badges, Trigger/TZ, Delivery, Active/Paused, and Recent Runs pane
    state.modal = Modal::Jobs {
        selected: 0,
        mode: crate::app::JobsModalMode::Browse,
    };
    let jobs_out = render_to_string(132, 34, &state);
    assert!(jobs_out.contains("Routines"));
    assert!(jobs_out.contains("[Bot]"));
    assert!(jobs_out.contains("[Evo-A]"));
    assert!(jobs_out.contains("[Backup]"));
    assert!(jobs_out.contains("cron · local"));
    assert!(jobs_out.contains("cron · UTC"));
    assert!(jobs_out.contains("[inbox]"));
    assert!(jobs_out.contains("[silent]"));
    assert!(jobs_out.contains("Recent Runs · repo-heartbeat"));
    assert!(jobs_out.contains("⊘ precheck"));
    assert!(jobs_out.contains("✓ ok"));
    assert!(jobs_out.contains("○ nothing"));
    assert!(jobs_out.contains("r/Enter run"));
    assert!(jobs_out.contains("e edit"));
    assert_clean_macos_ui(&jobs_out);

    // 2. Create Routine modal with 1-Click Presets [1..5]
    state.modal = state.open_new_job_modal(Some(1));
    let create_out = render_to_string(124, 34, &state);
    assert!(create_out.contains("New Job · Routine"));
    assert!(create_out.contains("[1] Nightly Skill Evolution"));
    assert!(create_out.contains("[3] Daily Auto-Backup"));
    assert!(create_out.contains("[5] Morning Brief"));
    assert!(create_out.contains("Evo-A · Skills"));
    assert!(create_out.contains("Local"));
    assert_clean_macos_ui(&create_out);

    // 3. Edit Routine modal pre-filled from an existing job
    let job_clone = state.jobs[0].clone();
    state.modal = state.open_edit_job_modal(&job_clone);
    let edit_out = render_to_string(124, 34, &state);
    assert!(edit_out.contains("Edit Routine"));
    assert!(edit_out.contains("repo-heartbeat"));
    assert!(edit_out.contains("Enter save"));
    assert_clean_macos_ui(&edit_out);
}

#[test]
fn renders_auto_confirm_badges_in_memory_and_evolution_modals() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    state.modal = Modal::Memory {
        query: String::new(),
        selected: 0,
        include_invalidated: false,
        mode: MemoryModalMode::Browse,
    };
    let mem_on = render_to_string(124, 30, &state);
    assert!(mem_on.contains("Auto-confirm: ON"));
    assert!(mem_on.contains("t auto-confirm"));

    state.auto_confirm_memory = false;
    let mem_off = render_to_string(124, 30, &state);
    assert!(mem_off.contains("Auto-confirm: OFF"));

    state.modal = Modal::Evolution {
        tab: crate::app::EvolutionTab::Skills,
        selected: 0,
        creating: false,
        name: String::new(),
        objective: String::new(),
        eval_cmd: String::new(),
        protected_paths: String::new(),
        focus: 0,
    };
    let evo_on = render_to_string(124, 30, &state);
    assert!(evo_on.contains("Auto-confirm: ON"));
    assert!(evo_on.contains("c auto-confirm"));

    state.auto_confirm_evolution = false;
    let evo_off = render_to_string(124, 30, &state);
    assert!(evo_off.contains("Auto-confirm: OFF"));
}

#[test]
fn renders_update_badge_states_and_version_notice() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let latest = crate::app::display_version(
        state
            .update_status
            .as_ref()
            .and_then(|s| s.latest_version.as_deref())
            .unwrap(),
    );
    let available = render_to_string(124, 40, &state);
    assert!(available.contains(&format!("↑ {latest}")));
    assert!(state.last_header_update_rect.get().width > 0);
    // Demo versions match, so no mismatch notice is shown.
    assert!(!available.contains("Daemon still runs"));

    let status = state.update_status.as_mut().unwrap();
    status.phase = hespa_proto::UpdatePhase::WaitingForIdle;
    let updating = render_to_string(124, 40, &state);
    assert!(updating.contains("updating…"));
    assert!(!updating.contains(&format!("↑ {latest}")));

    state.update_status.as_mut().unwrap().phase = hespa_proto::UpdatePhase::Error;
    assert!(render_to_string(124, 40, &state).contains("update failed"));

    state.update_status.as_mut().unwrap().phase = hespa_proto::UpdatePhase::UpToDate;
    let quiet = render_to_string(124, 40, &state);
    assert!(!quiet.contains("updating…"));
    assert!(!quiet.contains("update failed"));
    assert!(!quiet.contains(&format!("↑ {latest}")));
    assert_eq!(state.last_header_update_rect.get().width, 0);

    // Live daemon on an older build: one-line dismissable notice under the header.
    state.demo_mode = false;
    state.update_status.as_mut().unwrap().current_version = "0.0.1".to_owned();
    let notice = render_to_string(124, 40, &state);
    assert!(notice.contains("Daemon still runs v0.0.1 — it restarts automatically when idle"));
    assert!(state.last_version_notice_dismiss_rect.get().width > 0);
    assert_clean_macos_ui(&notice);

    state.dismiss_version_notice();
    let dismissed = render_to_string(124, 40, &state);
    assert!(!dismissed.contains("Daemon still runs"));
    assert_eq!(state.last_version_notice_rect.get().width, 0);
}

#[test]
fn renders_updates_modal_for_self_updating_and_managed_installs() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::Updates {
        selected: 0,
        scroll: 0,
    };
    let rendered = render_to_string(124, 44, &state);
    for needle in [
        "Updates",
        "Installed",
        "Latest",
        "Update available",
        "standalone binary · updates itself",
        "Update now to v",
        "Check again",
        "Automatic updates: on",
        "RELEASE NOTES",
        "Highlights",
        "Esc close",
    ] {
        assert!(rendered.contains(needle), "missing `{needle}`");
    }
    assert_eq!(state.last_update_action_hits.borrow().len(), 3);
    assert!(state.last_floating_modal_rect.get().width > 0);
    assert_clean_macos_ui(&rendered);

    let status = state.update_status.as_mut().unwrap();
    status.can_self_update = false;
    status.install_method = hespa_proto::InstallMethod::Homebrew;
    status.manual_command = Some("brew upgrade hespa".to_owned());
    status.auto_update = false;
    let managed = render_to_string(124, 44, &state);
    assert!(managed.contains("This install is managed by Homebrew. Update it with:"));
    assert!(managed.contains("brew upgrade hespa"));
    assert!(managed.contains("Copy update command"));
    assert!(managed.contains("Automatic updates: off"));
    assert!(!managed.contains("Update now"));

    // No status from an older daemon yet.
    state.update_status = None;
    let unknown = render_to_string(100, 30, &state);
    assert!(unknown.contains("has not reported update information"));
    assert!(unknown.contains("Check again"));
}

#[test]
fn renders_whats_new_notice_and_help_lists_update_command() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.update_status.as_mut().unwrap().just_updated = Some(hespa_proto::AppliedUpdate {
        from_version: "0.4.0".to_owned(),
        to_version: "0.5.0".to_owned(),
        release_notes: Some("## Highlights\n\n- Automatic updates".to_owned()),
        release_url: Some("https://example.invalid/releases/v0.5.0".to_owned()),
    });
    state.modal = Modal::WhatsNew { scroll: 0 };
    let rendered = render_to_string(110, 36, &state);
    assert!(rendered.contains("What's new"));
    assert!(rendered.contains("Hespa updated v0.4.0 → v0.5.0"));
    assert!(rendered.contains("Automatic updates"));
    assert!(rendered.contains("https://example.invalid/releases/v0.5.0"));
    assert!(rendered.contains("Enter / Esc dismiss"));
    assert_clean_macos_ui(&rendered);

    state.modal = Modal::Help;
    let help = render_to_string(110, 36, &state);
    assert!(help.contains("/update"));
    assert!(help.contains("Updates & what's new"));
}

#[test]
fn updates_modal_shows_disabled_reason_without_error_styling() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let status = state.update_status.as_mut().unwrap();
    status.phase = hespa_proto::UpdatePhase::Disabled;
    status.error = Some("HESPA_DISABLE_UPDATE_CHECK is set".to_owned());
    state.modal = Modal::Updates {
        selected: 0,
        scroll: 0,
    };
    let rendered = render_to_string(124, 44, &state);
    assert!(rendered.contains("Update checks disabled"));
    assert!(rendered.contains("Reason"));
    assert!(rendered.contains("HESPA_DISABLE_UPDATE_CHECK is set"));
    assert!(!rendered.contains("update failed"));
    assert!(state.last_update_action_hits.borrow().is_empty());
}

#[test]
fn renders_channels_modal_with_every_channel_and_state() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.open_channels_modal();
    let rendered = render_to_string(140, 40, &state);
    for needle in [
        " Channels ",
        "5 of 6 configured · 2 connected",
        "2 need attention",
        "CHANNEL",
        "STATE",
        "ACCOUNT",
        "CHATS",
        "ROUTES",
        "OUTBOX",
        "LAST IN",
        "DETAIL",
        "Telegram",
        "Discord",
        "Slack",
        "Matrix",
        "Signal",
        "Email",
        "connected",
        "starting",
        "degraded",
        "failed",
        "not configured",
        "@hespa_demo_bot",
        "6m ago",
        "r refresh",
        "p pairing requests",
        "Esc close",
    ] {
        assert!(rendered.contains(needle), "missing `{needle}`");
    }
    assert_clean_macos_ui(&rendered);

    // The selected channel's full detail shows under the table.
    state.modal = Modal::Channels { selected: 4 };
    let signal = render_to_string(140, 40, &state);
    assert!(signal.contains("signal-cli not found on PATH; install it or set [signal] http_url"));
    state.modal = Modal::Channels { selected: 5 };
    let email = render_to_string(140, 40, &state);
    assert!(email.contains("Add a [email] section to config.toml"));

    // Narrow terminals drop the detail column but keep the table and the detail block.
    state.modal = Modal::Channels { selected: 4 };
    let narrow = render_to_string(84, 30, &state);
    assert!(!narrow.contains("DETAIL"));
    assert!(narrow.contains("Signal"));
    assert!(narrow.contains("signal-cli not found"));

    // Before the daemon answers, the dialog says it is loading.
    let mut live = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    live.open_channels_modal();
    assert!(render_to_string(120, 30, &live).contains("Loading channel status"));
}

#[test]
fn renders_devices_modal_with_scannable_demo_qr_and_device_list() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.open_devices_modal();
    let rendered = render_to_string(124, 44, &state);
    for needle in [
        "Devices & notifications",
        "Signed-in devices (2)",
        "iPhone · Safari",
        "Mac · Firefox",
        "QR pairing",
        "Web Push",
        "22:00-07:00",
        "Pair a device",
        "Esc close",
    ] {
        assert!(rendered.contains(needle), "missing `{needle}`");
    }
    assert!(
        !rendered.contains('▀'),
        "no QR before a pairing code exists"
    );
    assert_eq!(state.last_devices_row_hits.borrow().len(), 2);
    assert_eq!(state.last_devices_action_hits.borrow().len(), 5);
    assert_clean_macos_ui(&rendered);

    state.apply_demo_devices_action(crate::app::DevicesAction::Pair);
    let paired = render_to_string(124, 50, &state);
    assert!(paired.contains("DEMO-2345"));
    assert!(paired.contains("Scan with your phone"));
    assert!(paired.contains("Tailscale"));
    assert!(
        paired.contains('▀') || paired.contains('▄'),
        "QR code half blocks"
    );

    // Too small for the QR: code and URL only, with a hint.
    let small = render_to_string(80, 26, &state);
    assert!(small.contains("DEMO-2345"));
    assert!(small.contains("Enlarge the terminal"));
}

#[test]
fn identities_modal_lists_demo_links_and_hints() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::Identities { selected: 1 };
    let rendered = render_to_string(110, 30, &state);
    assert!(rendered.contains("Linked identities"));
    assert!(rendered.contains("Person 1"));
    assert!(rendered.contains("123456789"));
    assert!(rendered.contains("U0123ABCD"));
    assert!(rendered.contains("u unlink"));
    assert_clean_macos_ui(&rendered);

    state.identity_groups.clear();
    state.modal = Modal::Identities { selected: 0 };
    let empty = render_to_string(110, 30, &state);
    assert!(empty.contains("No linked identities yet."));
}

#[test]
fn renders_the_maintenance_view_with_demo_data() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::Maintenance {
        confirm_vacuum: false,
    };
    let out = render_to_string(120, 40, &state);
    assert!(out.contains("MAINTENANCE & RETENTION"), "{out}");
    assert!(out.contains("hespa.db 48.0 MiB"), "{out}");
    assert!(out.contains("(scheduled)"), "{out}");
    assert!(out.contains("deleted 940 search rows"), "{out}");
    assert!(out.contains("history kept (opt-in"), "{out}");
    assert!(out.contains("Archived threads"), "{out}");
    assert!(out.contains("R run now"), "{out}");
    state.modal = Modal::Maintenance {
        confirm_vacuum: true,
    };
    let confirm = render_to_string(120, 40, &state);
    assert!(confirm.contains("V again"), "{confirm}");
}
