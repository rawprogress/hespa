use std::path::PathBuf;

use hespa_proto::{
    AppliedUpdate, EngineAvailability, EngineKind, EngineModelInfo, InstallMethod, ServerFrame,
    SlashCommandInfo, UpdatePhase, UpdateStatus,
};

use super::*;
use crate::theme::Theme;

#[test]
fn composer_editing_handles_unicode_word_delete_and_bracketed_paste() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    for c in "hello über world".chars() {
        app.composer_insert_char(c);
    }
    assert_eq!(app.composer, "hello über world");
    app.composer_delete_word();
    assert_eq!(app.composer, "hello über ");
    app.composer_move_left();
    app.composer_backspace();
    assert_eq!(app.composer, "hello übe ");

    app.composer_insert_str("line1\r\nline2\rline3");
    assert_eq!(app.composer, "hello übeline1\nline2\nline3 ");
    assert_eq!(
        app.composer_cursor,
        "hello übeline1\nline2\nline3".chars().count()
    );
}

#[test]
fn composer_collapses_large_paste_expands_on_send_and_deletes_atomically() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    app.composer_insert_str("Check: ");
    let big = "line 1\nline 2\nline 3\nline 4\nline 5";
    let token = app.composer_paste_text(big);
    assert_eq!(token.as_deref(), Some("[Pasted text #1 +5 lines]"));
    assert_eq!(app.composer, "Check: [Pasted text #1 +5 lines]");

    let expanded = app.composer_expand_pasted_text(&app.composer);
    assert_eq!(expanded, format!("Check: {big}"));

    // Atomic single-key Backspace removes the entire placeholder token + stored block.
    app.composer_backspace();
    assert_eq!(app.composer, "Check: ");
    assert!(app.composer_pasted_blocks.is_empty());

    // Short pastes (<4 lines and <300 chars) stay inline verbatim.
    assert_eq!(app.composer_paste_text("short\ntwo"), None);
    assert_eq!(app.composer, "Check: short\ntwo");
}

#[test]
fn fuzzy_command_palette_filters_and_ranks_matches() {
    let all = fuzzy_filter_commands("");
    assert_eq!(all.len(), PALETTE_COMMANDS.len());

    let postfach = fuzzy_filter_commands("postf");
    assert_eq!(
        postfach.first().map(|c| c.action),
        Some(CommandAction::OpenPostfach)
    );

    let hosts = fuzzy_filter_commands("tailscale");
    assert_eq!(
        hosts.first().map(|c| c.action),
        Some(CommandAction::OpenHosts)
    );

    let worktree = fuzzy_filter_commands("worktree");
    assert!(
        worktree
            .iter()
            .any(|c| c.action == CommandAction::WorktreeThread)
    );
    assert!(
        worktree
            .iter()
            .any(|c| c.action == CommandAction::WorktreeDiff)
    );

    let mem = fuzzy_filter_commands("memory");
    assert_eq!(
        mem.first().map(|c| c.action),
        Some(CommandAction::OpenMemory)
    );

    let mouse = fuzzy_filter_commands("toggle mouse");
    assert_eq!(
        mouse.first().map(|c| c.action),
        Some(CommandAction::ToggleMouse)
    );

    let none = fuzzy_filter_commands("zzzz-no-match");
    assert!(none.is_empty());
}

#[test]
fn slash_command_popup_filters_live_prefixes_and_merges_claude_skills() {
    assert_eq!(filter_slash_commands("/").len(), SLASH_COMMANDS.len());
    assert_eq!(
        filter_slash_commands("/th")
            .iter()
            .map(|c| c.name)
            .collect::<Vec<_>>(),
        vec!["/thread", "/theme"]
    );
    assert_eq!(
        parse_slash_command("/theme light"),
        Some(SlashCommand::Theme("light".to_owned()))
    );
    assert_eq!(
        filter_slash_commands("/wo")
            .iter()
            .map(|c| c.name)
            .collect::<Vec<_>>(),
        vec!["/worktree"]
    );
    assert_eq!(
        filter_slash_commands("/ho")
            .iter()
            .map(|c| c.name)
            .collect::<Vec<_>>(),
        vec!["/hooks", "/hosts"]
    );
    assert!(filter_slash_commands("/compact").is_empty());
    assert!(filter_slash_commands("/thread my-title").is_empty());
    assert!(filter_slash_commands("hello").is_empty());

    // Live SessionInit slash_commands merge seamlessly with Hespa commands.
    let mut app = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    app.engine_slash_commands = vec![
        SlashCommandInfo {
            name: "review-pr".to_owned(),
            description: "Review pull request diff".to_owned(),
            argument_hint: "<pr-number>".to_owned(),
        },
        SlashCommandInfo {
            name: "compact".to_owned(),
            description: "Compact session context".to_owned(),
            argument_hint: String::new(),
        },
    ];
    app.focus = Focus::Composer;
    app.composer_set("/rev");
    let matches = app.slash_popup_matches();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].name, "/review-pr");
    assert!(matches[0].from_engine);
    assert!(matches[0].takes_arg);
}

#[test]
fn individual_tool_and_thought_toggles_compose_with_global_toggles() {
    let mut app = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert!(!app.is_tool_expanded("toolu_demo_1"));
    assert!(!app.is_tool_expanded("toolu_demo_edit"));

    assert!(app.toggle_tool_card("toolu_demo_1"));
    assert!(app.is_tool_expanded("toolu_demo_1"));
    assert!(!app.is_tool_expanded("toolu_demo_edit"));

    // Global Ctrl+O expands all and resets individual overrides.
    app.toggle_all_tools();
    assert!(app.expand_tools);
    assert!(app.is_tool_expanded("toolu_demo_1"));
    assert!(app.is_tool_expanded("toolu_demo_edit"));

    // Individual click collapses just one card while global expand is on.
    assert!(!app.toggle_tool_card("toolu_demo_1"));
    assert!(!app.is_tool_expanded("toolu_demo_1"));
    assert!(app.is_tool_expanded("toolu_demo_edit"));

    // Thought block individual toggle works cleanly.
    app.toggle_all_tools(); // back to false
    assert!(!app.is_thought_expanded(2));
    assert!(app.toggle_thought_block(2));
    assert!(app.is_thought_expanded(2));
    assert!(!app.is_thought_expanded(99));
}

#[test]
fn slash_command_parser_covers_v03_commands_and_passes_through_unknown() {
    assert_eq!(parse_slash_command("/new"), Some(SlashCommand::NewBot));
    assert_eq!(parse_slash_command("/edit"), Some(SlashCommand::EditBot));
    assert_eq!(
        parse_slash_command("/persona overwrite"),
        Some(SlashCommand::Persona("overwrite".to_owned()))
    );
    assert_eq!(
        parse_slash_command("/thread perf-audit"),
        Some(SlashCommand::NewThread("perf-audit".to_owned()))
    );
    assert_eq!(
        parse_slash_command("/worktree fix-auth"),
        Some(SlashCommand::WorktreeThread("fix-auth".to_owned()))
    );
    assert_eq!(
        parse_slash_command("/fork alt-design"),
        Some(SlashCommand::ForkSession("alt-design".to_owned()))
    );
    assert_eq!(
        parse_slash_command("/search sqlite wal"),
        Some(SlashCommand::Search("sqlite wal".to_owned()))
    );
    assert_eq!(
        parse_slash_command("/attach /tmp/shot.png"),
        Some(SlashCommand::Attach("/tmp/shot.png".to_owned()))
    );
    assert_eq!(parse_slash_command("/inbox"), Some(SlashCommand::Inbox));
    assert_eq!(parse_slash_command("/jobs"), Some(SlashCommand::Jobs));
    assert_eq!(
        parse_slash_command("/knowledge"),
        Some(SlashCommand::Knowledge(String::new()))
    );
    assert_eq!(parse_slash_command("/hosts"), Some(SlashCommand::Hosts));
    assert_eq!(parse_slash_command("/onboard"), Some(SlashCommand::Onboard));
    assert_eq!(parse_slash_command("/setup"), Some(SlashCommand::Onboard));
    assert_eq!(parse_slash_command("/quota"), Some(SlashCommand::Quota));
    assert_eq!(parse_slash_command("/copy"), Some(SlashCommand::Copy));
    assert_eq!(
        parse_slash_command("/copy code"),
        Some(SlashCommand::CopyCode)
    );
    assert_eq!(
        parse_slash_command("/memory"),
        Some(SlashCommand::Memory(String::new()))
    );
    assert_eq!(
        parse_slash_command("/memory rust"),
        Some(SlashCommand::Memory("rust".to_owned()))
    );
    assert_eq!(parse_slash_command("/room"), Some(SlashCommand::Room));
    assert_eq!(parse_slash_command("/audit"), Some(SlashCommand::Audit));
    assert_eq!(
        parse_slash_command("/rewind"),
        Some(SlashCommand::Rewind(None))
    );
    assert_eq!(
        parse_slash_command("/rewind #12"),
        Some(SlashCommand::Rewind(Some(12)))
    );
    assert_eq!(
        parse_slash_command("/msg"),
        Some(SlashCommand::MessageActions(None))
    );
    assert_eq!(
        parse_slash_command("/msg 7"),
        Some(SlashCommand::MessageActions(Some(7)))
    );
    assert_eq!(
        parse_slash_command("/resend"),
        Some(SlashCommand::EditLastMessage)
    );
    assert_eq!(
        crate::app::commands::parse_fork_arg("#5 alt idea"),
        (Some(5), "alt idea".to_owned())
    );
    assert_eq!(
        crate::app::commands::parse_fork_arg("#5"),
        (Some(5), String::new())
    );
    assert_eq!(
        crate::app::commands::parse_fork_arg("plain title"),
        (None, "plain title".to_owned())
    );
    assert_eq!(parse_slash_command("/library"), Some(SlashCommand::Library));
    assert_eq!(parse_slash_command("/diff"), Some(SlashCommand::Diff));
    assert_eq!(parse_slash_command("/merge"), Some(SlashCommand::Merge));
    assert_eq!(parse_slash_command("/discard"), Some(SlashCommand::Discard));
    assert_eq!(parse_slash_command("/menu"), Some(SlashCommand::Menu));
    assert_eq!(
        parse_slash_command("/steer"),
        Some(SlashCommand::Steer(String::new()))
    );
    assert_eq!(
        parse_slash_command("/steer focus on tests"),
        Some(SlashCommand::Steer("focus on tests".to_owned()))
    );
    assert_eq!(
        parse_slash_command("/queue"),
        Some(SlashCommand::Queue(String::new()))
    );
    assert_eq!(
        parse_slash_command("/queue run benchmarks"),
        Some(SlashCommand::Queue("run benchmarks".to_owned()))
    );
    assert_eq!(parse_slash_command("/clear"), Some(SlashCommand::Clear));
    assert_eq!(parse_slash_command("/help"), Some(SlashCommand::Help));

    assert_eq!(
        filter_slash_commands("/copy c")
            .iter()
            .map(|c| c.name)
            .collect::<Vec<_>>(),
        vec!["/copy code"]
    );

    // Unrecognized CLI slash commands pass straight through!
    assert_eq!(parse_slash_command("/compact"), None);
    assert_eq!(parse_slash_command("/verify all"), None);
    assert_eq!(parse_slash_command("normal message"), None);
}

#[test]
fn onboarding_again_picks_a_free_bot_name() {
    use super::bot_forms::free_bot_name;
    assert_eq!(free_bot_name("main", std::iter::empty()), "main");
    assert_eq!(
        free_bot_name("main", ["Main", "main-2", "coder"].into_iter()),
        "main-3"
    );
    let onboard = fuzzy_filter_commands("onboarding");
    assert_eq!(
        onboard.first().map(|c| c.action),
        Some(CommandAction::OpenOnboarding)
    );
}

#[test]
fn empty_bots_triggers_two_step_onboarding_with_detected_engines() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    app.apply_server_frame(ServerFrame::HelloAck {
        protocol_version: hespa_proto::PROTOCOL_VERSION,
        min_protocol_version: 1,
        daemon_version: "0.3.0".to_owned(),
        claude_version: Some("2.1.336".to_owned()),
        host_name: "devbox".to_owned(),
        engines: vec![
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::ClaudeCode,
                available: false,
                version: None,
                logged_in: false,
                models: Vec::new(),
            },
            EngineAvailability {
                acp_presets: Vec::new(),
                engine: EngineKind::Codex,
                available: true,
                version: Some("0.41.0".to_owned()),
                logged_in: true,
                models: Vec::new(),
            },
        ],
        active_goals: Vec::new(),
        active_loops: Vec::new(),
        kanban_open_count: 0,
        hooks_count: 0,
        config_issues: Vec::new(),
        features: Vec::new(),
    });
    app.apply_server_frame(ServerFrame::Bots { bots: Vec::new() });
    assert!(matches!(
        app.modal,
        Modal::Onboarding {
            step: 0,
            engine_idx: 1,
            ..
        }
    ));
}

#[test]
fn v5_goal_loop_handoff_save_and_at_ref_parsers_cover_all_forms() {
    // /goal with inline contract clauses + --max-turns
    let parsed = parse_goal_command(
        "Ship v0.4 cleanly verify: cargo test --workspace constraints: zero unwrap boundaries: crates/hespa-tui only stop when: all green --max-turns 12",
    );
    assert_eq!(
        parsed,
        Ok(ParsedGoalCommand::Set {
            objective: "Ship v0.4 cleanly".to_owned(),
            contract: hespa_proto::GoalContract {
                verification: Some("cargo test --workspace".to_owned()),
                constraints: Some("zero unwrap".to_owned()),
                boundaries: Some("crates/hespa-tui only".to_owned()),
                stop_when: Some("all green".to_owned()),
            },
            quality_gates: Vec::new(),
            max_turns: 12,
        })
    );
    assert_eq!(
        parse_goal_command("pause"),
        Ok(ParsedGoalCommand::Action(
            hespa_proto::GoalActionKind::Pause
        ))
    );
    assert_eq!(
        parse_goal_command("resume"),
        Ok(ParsedGoalCommand::Action(
            hespa_proto::GoalActionKind::Resume
        ))
    );
    assert_eq!(
        parse_goal_command("clear"),
        Ok(ParsedGoalCommand::Action(
            hespa_proto::GoalActionKind::Clear
        ))
    );
    assert_eq!(
        parse_goal_command("add write tests"),
        Ok(ParsedGoalCommand::Action(
            hespa_proto::GoalActionKind::AddSubgoal {
                text: "write tests".to_owned()
            }
        ))
    );
    assert_eq!(
        parse_goal_command("gate add cargo clippy"),
        Ok(ParsedGoalCommand::Action(
            hespa_proto::GoalActionKind::AddGate {
                command: "cargo clippy".to_owned()
            }
        ))
    );
    assert_eq!(
        parse_goal_command("gate list"),
        Ok(ParsedGoalCommand::GateList)
    );
    assert_eq!(
        parse_goal_command("gate clear"),
        Ok(ParsedGoalCommand::Action(
            hespa_proto::GoalActionKind::ClearGates
        ))
    );

    // /loop fixed interval, self-paced, --times, --forever, actions
    assert_eq!(
        parse_loop_command("5m check CI status --times 10"),
        Ok(ParsedLoopCommand::Set {
            prompt: "check CI status".to_owned(),
            interval_secs: Some(300),
            max_ticks: 10,
        })
    );
    assert_eq!(
        parse_loop_command("watch deploy logs --forever"),
        Ok(ParsedLoopCommand::Set {
            prompt: "watch deploy logs".to_owned(),
            interval_secs: None,
            max_ticks: 0,
        })
    );
    assert_eq!(
        parse_loop_command("stop"),
        Ok(ParsedLoopCommand::Action(hespa_proto::LoopActionKind::Stop))
    );

    // /handoff
    assert_eq!(
        parse_handoff_command("telegram"),
        Ok(ParsedHandoffCommand {
            target: hespa_proto::HandoffTarget::Telegram,
            chat_id: None,
        })
    );
    assert_eq!(
        parse_handoff_command("discord 12345"),
        Ok(ParsedHandoffCommand {
            target: hespa_proto::HandoffTarget::Discord,
            chat_id: Some("12345".to_owned()),
        })
    );
    assert_eq!(
        parse_handoff_command("slack C0123"),
        Ok(ParsedHandoffCommand {
            target: hespa_proto::HandoffTarget::Slack,
            chat_id: Some("C0123".to_owned()),
        })
    );
    assert!(parse_handoff_command("matrix").is_err());

    // /save
    assert_eq!(
        parse_save_command(""),
        ParsedSaveCommand {
            format: hespa_proto::ExportFormat::Markdown,
            filename: None,
        }
    );
    assert_eq!(
        parse_save_command("json dump.json"),
        ParsedSaveCommand {
            format: hespa_proto::ExportFormat::Json,
            filename: Some("dump.json".to_owned()),
        }
    );
    assert_eq!(
        parse_save_command("report.html"),
        ParsedSaveCommand {
            format: hespa_proto::ExportFormat::Html,
            filename: Some("report.html".to_owned()),
        }
    );

    // Inline @-ContextRef token extraction
    assert_eq!(
        extract_at_ref_token("check @file:src/lib", 19),
        Some((6, 19, "@file:src/lib".to_owned()))
    );
    assert_eq!(extract_at_ref_token("plain text", 10), None);
    assert_eq!(extract_at_ref_token("email@example.com", 17), None);
}

#[test]
fn finder_drag_drop_path_parser_handles_escapes_quotes_file_urls_and_multi_file() {
    let dir =
        std::env::temp_dir().join(format!("hespa-tui-drop-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("Screenshot 2026.png");
    let pdf = dir.join("Q3 Report.pdf");
    let txt = dir.join("notes.txt");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n1234").unwrap();
    std::fs::write(&pdf, vec![b'%'; 1536]).unwrap();
    std::fs::write(&txt, b"hello").unwrap();

    // 1. Backslash-escaped spaces (macOS Finder drag-and-drop)
    let escaped_png = png.to_string_lossy().replace(' ', "\\ ");
    let parsed_png = parse_pasted_file_paths(&escaped_png).unwrap();
    assert_eq!(parsed_png, vec![png.clone()]);
    let att_png = attachment_from_disk_path(&parsed_png[0]);
    assert!(att_png.is_image());
    assert_eq!(att_png.filename(), "Screenshot 2026.png");

    // 2. Single-quoted and double-quoted paths
    let single_quoted = format!("'{}'", pdf.to_string_lossy());
    let double_quoted = format!("\"{}\"", pdf.to_string_lossy());
    assert_eq!(
        parse_pasted_file_paths(&single_quoted),
        Some(vec![pdf.clone()])
    );
    assert_eq!(
        parse_pasted_file_paths(&double_quoted),
        Some(vec![pdf.clone()])
    );
    let att_pdf = attachment_from_disk_path(&pdf);
    assert!(!att_pdf.is_image());
    assert_eq!(att_pdf.media_type(), "application/pdf");
    assert_eq!(att_pdf.filename(), "Q3 Report.pdf");

    // 3. file:// URL with percent-encoded spaces
    let url = format!("file://{}", pdf.to_string_lossy().replace(' ', "%20"));
    assert_eq!(parse_pasted_file_paths(&url), Some(vec![pdf.clone()]));

    // 4. Multi-file space-separated and newline-separated drops
    let escaped_pdf = pdf.to_string_lossy().replace(' ', "\\ ");
    let multi_space = format!("{escaped_png} {escaped_pdf} {}", txt.to_string_lossy());
    assert_eq!(
        parse_pasted_file_paths(&multi_space),
        Some(vec![png.clone(), pdf.clone(), txt.clone()])
    );
    let multi_lines = format!(
        "{}\n{}\n{}",
        png.to_string_lossy(),
        url,
        txt.to_string_lossy()
    );
    assert_eq!(
        parse_pasted_file_paths(&multi_lines),
        Some(vec![png.clone(), pdf.clone(), txt.clone()])
    );

    // 5. Normal prose or mixed missing files must NOT be misclassified as attachments
    assert_eq!(parse_pasted_file_paths("just normal pasted text"), None);
    assert_eq!(
        parse_pasted_file_paths(&format!("{escaped_png} /definitely/missing/file.pdf")),
        None
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v04_server_frames_and_slash_commands_sync_app_state() {
    use chrono::{Duration as ChronoDuration, Utc};
    use hespa_proto::{
        BotSandboxConfig, ChannelKind, ChannelPairingCode, LibraryItemMeta, SandboxMode,
        ServerFrame,
    };

    assert_eq!(
        parse_slash_command("/sandbox docker net:off"),
        Some(SlashCommand::Sandbox("docker net:off".to_owned()))
    );
    assert_eq!(parse_slash_command("/pairing"), Some(SlashCommand::Pairing));
    assert_eq!(parse_slash_command("/pair"), Some(SlashCommand::PairDevice));
    assert_eq!(parse_slash_command("/devices"), Some(SlashCommand::Devices));
    assert_eq!(
        parse_slash_command("/channels"),
        Some(SlashCommand::Channels)
    );
    assert_eq!(
        parse_slash_command("/channel"),
        Some(SlashCommand::Channels)
    );
    assert_eq!(parse_slash_command("/phone"), Some(SlashCommand::Devices));

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    let bot_id = Uuid::new_v4();
    let host_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    let job_id = Uuid::new_v4();
    let task_id = Uuid::new_v4();
    let now = Utc::now();

    state.apply_server_frame(ServerFrame::BotSandboxes {
        sandboxes: vec![BotSandboxConfig {
            bot_id,
            mode: SandboxMode::Docker,
            image: Some("ubuntu:24.04".to_owned()),
            network_none: true,
        }],
    });
    assert_eq!(
        state.bot_sandboxes.get(&bot_id).map(|s| s.mode),
        Some(SandboxMode::Docker)
    );

    state.apply_server_frame(ServerFrame::HostAuthUpdated {
        host_id,
        auth_token_env: Some("HESPA_MESH_KEY".to_owned()),
    });
    assert_eq!(
        state.host_auth_envs.get(&host_id).map(String::as_str),
        Some("HESPA_MESH_KEY")
    );
    state.apply_server_frame(ServerFrame::HostAuthUpdated {
        host_id,
        auth_token_env: None,
    });
    assert!(!state.host_auth_envs.contains_key(&host_id));
    // After a restart the host list itself carries the configured variable.
    state.apply_server_frame(ServerFrame::Hosts {
        hosts: vec![hespa_proto::HostNode {
            id: host_id,
            name: "peer".to_owned(),
            ws_url: "ws://peer:7420/ws".to_owned(),
            tailscale_name: None,
            created_at: now,
            auth_token_env: Some("HESPA_MESH_KEY".to_owned()),
        }],
    });
    assert_eq!(
        state.host_auth_envs.get(&host_id).map(String::as_str),
        Some("HESPA_MESH_KEY")
    );

    state.apply_server_frame(ServerFrame::PairingCodes {
        codes: vec![ChannelPairingCode {
            code: "PAIR99AB".to_owned(),
            channel: ChannelKind::Discord,
            external_id: "dc:1029".to_owned(),
            display_name: "Sam".to_owned(),
            created_at: now,
            expires_at: now + ChronoDuration::minutes(55),
        }],
    });
    assert_eq!(state.pairing_codes.len(), 1);
    assert_eq!(state.unread_inbox_count(), 1);
    state.apply_server_frame(ServerFrame::PairingResolved {
        code: "PAIR99AB".to_owned(),
        approved: true,
        channel: ChannelKind::Discord,
        external_id: "dc:1029".to_owned(),
        persisted: true,
        persist_error: None,
    });
    assert!(state.pairing_codes.is_empty());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Approved discord pairing `PAIR99AB` (dc:1029) · saved to config.toml")
    );
    assert_eq!(state.unread_inbox_count(), 0);

    state.apply_server_frame(ServerFrame::LibraryMeta {
        items: vec![LibraryItemMeta {
            item_id,
            source_url: Some("https://agentskills.io/s/demo/SKILL.md".to_owned()),
            pinned_sha: Some("deadbeef".to_owned()),
            requires_bins: vec!["git".to_owned()],
            requires_env: Vec::new(),
            requires_os: Vec::new(),
            pinned: true,
            archived: false,
            use_count: 7,
            last_used_at: Some(now),
            eligible: true,
            missing_requirements: Vec::new(),
        }],
    });
    assert_eq!(
        state.library_meta.get(&item_id).map(|m| m.use_count),
        Some(7)
    );

    state.modal = Modal::Jobs {
        selected: 0,
        mode: JobsModalMode::Scratchpad {
            job_id,
            job_name: "nightly".to_owned(),
            content: String::new(),
            loading: true,
        },
    };
    state.apply_server_frame(ServerFrame::JobScratch {
        job_id,
        scratch: "cursor=42".to_owned(),
    });
    assert_eq!(
        state.job_scratches.get(&job_id).map(String::as_str),
        Some("cursor=42")
    );
    assert!(matches!(
        &state.modal,
        Modal::Jobs {
            mode: JobsModalMode::Scratchpad { content, loading: false, .. },
            ..
        } if content == "cursor=42"
    ));

    state.apply_server_frame(ServerFrame::KanbanContracts {
        contracts: vec![(task_id, "org/repo".to_owned())],
    });
    assert_eq!(
        state.kanban_contracts.get(&task_id).map(String::as_str),
        Some("org/repo")
    );
}

#[test]
fn antigravity_engine_and_remember_command_and_live_memory_toast() {
    assert!(ENGINE_CHOICES.contains(&EngineKind::Antigravity));
    assert_eq!(engine_short_tag(EngineKind::Antigravity), "agy");

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    let defaults = state.effective_engines();
    assert!(defaults.iter().any(|e| e.engine == EngineKind::Antigravity));

    assert_eq!(
        parse_slash_command("/remember Always use dark mode"),
        Some(SlashCommand::Remember("Always use dark mode".to_owned()))
    );
    assert!(
        filter_slash_commands("/rem")
            .iter()
            .any(|cmd| cmd.name == "/remember")
    );
    assert_eq!(
        parse_remember_arg("editor | prefers | neovim"),
        Some((
            "editor".to_owned(),
            "prefers".to_owned(),
            "neovim".to_owned()
        ))
    );
    assert_eq!(
        parse_remember_arg("Always run clippy before commit"),
        Some((
            "user".to_owned(),
            "note".to_owned(),
            "Always run clippy before commit".to_owned()
        ))
    );
    assert_eq!(parse_remember_arg("   "), None);
    assert_eq!(parse_remember_arg("only | two"), None);

    let now = chrono::Utc::now();
    let fact_id = uuid::Uuid::new_v4();
    state.apply_server_frame(ServerFrame::MemoryUpdated {
        fact: hespa_proto::MemoryFact {
            id: fact_id,
            bot_id: None,
            subject: "deploy".to_owned(),
            predicate: "target".to_owned(),
            object: "eu-central-1".to_owned(),
            valid_from: now,
            valid_until: None,
            observed_at: now,
            source_session_id: None,
            source_seq: None,
            epistemic: hespa_proto::EpistemicState::Confirmed,
            base_salience: 0.9,
            access_count: 1,
            superseded_by: None,
            invalidation_reason: None,
        },
    });
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Memory saved: deploy target")
    );
    assert_eq!(state.memory_facts.len(), 1);

    // Invalidated fact emits invalidation toast rather than saved toast.
    state.apply_server_frame(ServerFrame::MemoryUpdated {
        fact: hespa_proto::MemoryFact {
            id: fact_id,
            bot_id: None,
            subject: "deploy".to_owned(),
            predicate: "target".to_owned(),
            object: "eu-central-1".to_owned(),
            valid_from: now,
            valid_until: Some(now),
            observed_at: now,
            source_session_id: None,
            source_seq: None,
            epistemic: hespa_proto::EpistemicState::Confirmed,
            base_salience: 0.9,
            access_count: 1,
            superseded_by: None,
            invalidation_reason: Some("migrated".to_owned()),
        },
    });
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Memory invalidated: deploy target")
    );
}

#[test]
fn models_for_engine_uses_native_discovered_models_and_never_leaks_claude_aliases() {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    state.engines = vec![
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::ClaudeCode,
            available: true,
            version: Some("2.1.336".to_owned()),
            logged_in: true,
            models: Vec::new(),
        },
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Codex,
            available: true,
            version: Some("0.41.0".to_owned()),
            logged_in: true,
            models: Vec::new(),
        },
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Gemini,
            available: false,
            version: None,
            logged_in: false,
            models: Vec::new(),
        },
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Antigravity,
            available: true,
            version: Some("1.5.25".to_owned()),
            logged_in: true,
            models: vec![
                EngineModelInfo {
                    id: "gemini-4-neon-high".to_owned(),
                    display_name: "Gemini 4 Neon (High)".to_owned(),
                },
                EngineModelInfo {
                    id: "claude-opus-4-6-thinking".to_owned(),
                    display_name: "Claude Opus 4.6 (Thinking)".to_owned(),
                },
            ],
        },
    ];

    // Antigravity returns ONLY "default" + its native discovered models (never Claude's opus/sonnet/haiku)
    let agy_models = state.models_for_engine(EngineKind::Antigravity);
    assert_eq!(
        agy_models,
        vec![
            ("default".to_owned(), None),
            (
                "Gemini 4 Neon (High)".to_owned(),
                Some("gemini-4-neon-high".to_owned())
            ),
            (
                "Claude Opus 4.6 (Thinking)".to_owned(),
                Some("claude-opus-4-6-thinking".to_owned())
            ),
        ]
    );
    assert!(
        !agy_models
            .iter()
            .any(|(_, id)| matches!(id.as_deref(), Some("opus" | "sonnet" | "haiku")))
    );

    // Codex & Gemini with empty discovered models return ONLY ("default", None) — never Claude aliases
    assert_eq!(
        state.models_for_engine(EngineKind::Codex),
        vec![("default".to_owned(), None)]
    );
    assert_eq!(
        state.models_for_engine(EngineKind::Gemini),
        vec![("default".to_owned(), None)]
    );

    // ClaudeCode offline/empty falls back to opus, sonnet, haiku
    assert_eq!(
        state.models_for_engine(EngineKind::ClaudeCode),
        vec![
            ("default".to_owned(), None),
            ("opus".to_owned(), Some("opus".to_owned())),
            ("sonnet".to_owned(), Some("sonnet".to_owned())),
            ("haiku".to_owned(), Some("haiku".to_owned())),
        ]
    );

    // resolve_model_arg matches display_name, ID, default, and arbitrary custom strings
    assert_eq!(
        state.resolve_model_arg(EngineKind::Antigravity, "default"),
        None
    );
    assert_eq!(
        state.resolve_model_arg(EngineKind::Antigravity, "Gemini 4 Neon (High)"),
        Some("gemini-4-neon-high".to_owned())
    );
    assert_eq!(
        state.resolve_model_arg(EngineKind::Antigravity, "GEMINI-4-NEON-HIGH"),
        Some("gemini-4-neon-high".to_owned())
    );
    assert_eq!(
        state.resolve_model_arg(EngineKind::Antigravity, "custom-agy-model-v2"),
        Some("custom-agy-model-v2".to_owned())
    );

    // models_for_edit_bot preserves a custom model on the original engine, drops it on engine switch
    let preserved = state.models_for_edit_bot(
        EngineKind::Antigravity,
        EngineKind::Antigravity,
        Some("my-custom-agy"),
    );
    assert_eq!(
        preserved.last(),
        Some(&("my-custom-agy".to_owned(), Some("my-custom-agy".to_owned())))
    );
    let switched = state.models_for_edit_bot(
        EngineKind::Codex,
        EngineKind::Antigravity,
        Some("my-custom-agy"),
    );
    assert_eq!(switched, vec![("default".to_owned(), None)]);
}

#[test]
fn hides_missing_deprecated_gemini_engine_unless_installed_or_editing_legacy_bot() {
    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));

    // Default fallback omits deprecated missing Gemini
    let defaults = state.effective_engines();
    assert_eq!(defaults.len(), 3);
    assert!(!defaults.iter().any(|e| e.engine == EngineKind::Gemini));
    assert!(
        !state
            .visible_engine_choices(None)
            .contains(&EngineKind::Gemini)
    );

    // When daemon reports Gemini unavailable, omit it from effective_engines and visible choices
    state.engines = vec![
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::ClaudeCode,
            available: true,
            version: Some("2.1.336".to_owned()),
            logged_in: true,
            models: Vec::new(),
        },
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Codex,
            available: true,
            version: Some("0.41.0".to_owned()),
            logged_in: true,
            models: Vec::new(),
        },
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Gemini,
            available: false,
            version: None,
            logged_in: false,
            models: Vec::new(),
        },
        EngineAvailability {
            acp_presets: Vec::new(),
            engine: EngineKind::Antigravity,
            available: true,
            version: Some("1.5.25".to_owned()),
            logged_in: true,
            models: Vec::new(),
        },
    ];
    assert_eq!(state.effective_engines().len(), 3);
    assert!(
        !state
            .visible_engine_choices(None)
            .contains(&EngineKind::Gemini)
    );

    // Editing a legacy Gemini bot keeps Gemini selectable
    assert!(
        state
            .visible_engine_choices(Some(EngineKind::Gemini))
            .contains(&EngineKind::Gemini)
    );

    // If Gemini IS installed on PATH, it reappears cleanly
    state.engines[2].available = true;
    assert_eq!(state.effective_engines().len(), 4);
    assert!(
        state
            .visible_engine_choices(None)
            .contains(&EngineKind::Gemini)
    );
}

#[test]
fn evolution_server_frames_and_slash_command_update_state_and_toasts() {
    assert_eq!(
        parse_slash_command("/evolve"),
        Some(SlashCommand::Evolution)
    );
    assert_eq!(
        parse_slash_command("/evolution"),
        Some(SlashCommand::Evolution)
    );
    assert!(
        filter_slash_commands("/ev")
            .iter()
            .any(|cmd| cmd.name == "/evolve")
    );

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert!(!state.evolution_episodes.is_empty());
    assert!(!state.evolution_candidates.is_empty());
    assert!(!state.evolution_campaigns.is_empty());
    assert_eq!(state.evolution_variants.len(), 2);
    assert!(state.evolution_summary.active_skills >= 1);
    assert!(state.evolution_summary.frontier_variants >= 1);

    let now = chrono::Utc::now();
    let cand = hespa_proto::EvolutionCandidate {
        id: uuid::Uuid::new_v4(),
        bot_id: state.bots[0].id,
        parent_candidate_id: None,
        artifact_kind: hespa_proto::EvolutionArtifactKind::Skill,
        title: "zero-unwrap-discipline".to_owned(),
        content: "# Zero Unwrap\nUse ? or ok_or.".to_owned(),
        hypothesis: "Prevents clippy::unwrap_used failures.".to_owned(),
        evidence_summary: "Mined from 4 traces".to_owned(),
        source_session_id: state.selected_session_id,
        status: hespa_proto::EvolutionCandidateStatus::Active,
        pareto_status: hespa_proto::ParetoStatus::Frontier,
        library_item_id: None,
        promoted_fact_id: None,
        uses: 5,
        clean_turns: 5,
        error_turns: 0,
        avg_retries: 0.0,
        created_at: now,
        updated_at: now,
    };
    state.apply_server_frame(ServerFrame::EvolutionCandidateUpdated {
        candidate: cand.clone(),
    });
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Evolution `zero-unwrap-discipline` → active")
    );

    let var = hespa_proto::EvolutionVariant {
        id: uuid::Uuid::new_v4(),
        campaign_id: state.evolution_campaigns[0].id,
        parent_variant_id: None,
        generation: 3,
        branch_name: "hespa/evo/fts5-gen-3".to_owned(),
        worktree_path: "/tmp/wt".to_owned(),
        commit_sha: Some("abc1234".to_owned()),
        hypothesis: "Faster prefix scan".to_owned(),
        diff_summary: "db.rs (+5/-2)".to_owned(),
        eval_passed: true,
        score: 0.98,
        duration_ms: 3200,
        pareto_frontier: true,
        cmp_score: 0.99,
        status: hespa_proto::EvolutionVariantStatus::Passed,
        eval_output: "ok".to_owned(),
        created_at: now,
    };
    state.apply_server_frame(ServerFrame::EvolutionVariantUpdated { variant: var });
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Variant `hespa/evo/fts5-gen-3` → passed · FRONTIER")
    );

    state.apply_server_frame(ServerFrame::EvolutionSummaryUpdated {
        summary: hespa_proto::EvolutionSummary {
            open_episodes: 4,
            pending_candidates: 2,
            active_skills: 3,
            retired_skills: 1,
            campaigns_count: 1,
            passed_variants: 3,
            frontier_variants: 2,
        },
    });
    assert_eq!(state.evolution_summary.open_episodes, 4);
    assert_eq!(state.evolution_summary.frontier_variants, 2);
}

#[test]
fn routines_slash_alias_job_runs_frames_presets_and_edit_spec() {
    assert_eq!(parse_slash_command("/routines"), Some(SlashCommand::Jobs));
    assert_eq!(parse_slash_command("/routine"), Some(SlashCommand::Jobs));
    assert!(
        filter_slash_commands("/rou")
            .iter()
            .any(|cmd| cmd.name == "/routines")
    );

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert!(state.jobs.len() >= 4);
    assert!(!state.job_runs.is_empty());
    assert!(
        state
            .jobs
            .iter()
            .any(|j| j.kind == hespa_proto::JobKind::FeedWatch)
    );
    assert!(
        state
            .jobs
            .iter()
            .any(|j| j.kind == hespa_proto::JobKind::CalendarWatch)
    );
    assert!(crate::app::JOB_KIND_CHOICES.contains(&hespa_proto::JobKind::FeedWatch));
    let feed_idx = crate::app::JOB_KIND_CHOICES
        .iter()
        .position(|k| *k == hespa_proto::JobKind::FeedWatch)
        .unwrap();
    let backup_idx = crate::app::JOB_ACTION_CHOICES
        .iter()
        .position(|c| *c == crate::app::JobActionChoice::Backup)
        .unwrap();
    assert_eq!(crate::app::fit_action_to_kind(feed_idx, backup_idx), 0);
    assert_eq!(crate::app::fit_action_to_kind(0, backup_idx), backup_idx);
    let reminder_idx = crate::app::next_watch_action_idx(0);
    assert_eq!(
        crate::app::JOB_ACTION_CHOICES[reminder_idx],
        crate::app::JobActionChoice::Reminder
    );
    assert_eq!(crate::app::next_watch_action_idx(reminder_idx), 0);

    let job_id = state.jobs[0].id;
    let bot_id = state.jobs[0].bot_id;
    let now = chrono::Utc::now();

    // ServerFrame::JobRuns replaces runs for that job_id while keeping others.
    let run_id = uuid::Uuid::new_v4();
    state.apply_server_frame(ServerFrame::JobRuns {
        job_id: Some(job_id),
        runs: vec![hespa_proto::JobRun {
            id: run_id,
            job_id,
            bot_id,
            trigger: "schedule".to_owned(),
            outcome: hespa_proto::JobRunOutcome::NothingToDo,
            session_id: None,
            summary: "Clean tree".to_owned(),
            started_at: now,
            finished_at: Some(now),
            duration_ms: Some(35),
        }],
    });
    assert_eq!(state.runs_for_job(job_id).len(), 1);
    assert_eq!(state.runs_for_job(job_id)[0].id, run_id);

    // ServerFrame::JobRunUpdated updates live and emits subtle completion toast.
    state.apply_server_frame(ServerFrame::JobRunUpdated {
        run: hespa_proto::JobRun {
            id: run_id,
            job_id,
            bot_id,
            trigger: "manual".to_owned(),
            outcome: hespa_proto::JobRunOutcome::Succeeded,
            session_id: None,
            summary: "Posted 1 CI alert".to_owned(),
            started_at: now,
            finished_at: Some(now),
            duration_ms: Some(420),
        },
    });
    assert_eq!(
        state.runs_for_job(job_id)[0].outcome,
        hespa_proto::JobRunOutcome::Succeeded
    );
    assert!(
        state
            .status_banner
            .as_deref()
            .is_some_and(|b| b.contains("repo-heartbeat") && b.contains("Posted 1 CI alert"))
    );

    // Verify all 5 presets produce valid CreateJobSpec (including System Actions with empty prompt).
    for (preset, expected_kind) in [
        (1u8, "evolve_layer_a"),
        (2u8, "evolve_layer_b"),
        (3u8, "backup"),
        (4u8, "bot_prompt"),
        (5u8, "bot_prompt"),
    ] {
        state.modal = state.open_new_job_modal(Some(preset));
        let spec = state
            .build_create_job_spec()
            .expect("preset should build a valid CreateJobSpec");
        assert_eq!(spec.action.kind_str(), expected_kind);
        assert!(spec.use_local_tz);
    }

    // Verify open_edit_job_modal -> build_update_job_spec round-trip.
    let job_clone = state.jobs[0].clone();
    state.modal = state.open_edit_job_modal(&job_clone);
    if let Modal::CreateJob {
        name,
        use_local_tz,
        active_hours,
        ..
    } = &mut state.modal
    {
        *name = "repo-heartbeat-v2".to_owned();
        *use_local_tz = false;
        active_hours.clear();
    }
    let (updated_id, update_spec) = state
        .build_update_job_spec()
        .expect("edit modal should build UpdateJobSpec");
    assert_eq!(updated_id, job_clone.id);
    assert_eq!(update_spec.name.as_deref(), Some("repo-heartbeat-v2"));
    assert_eq!(update_spec.use_local_tz, Some(false));
    assert_eq!(update_spec.active_hours, Some(None));
}

fn task_frame(session_id: Uuid, seq: i64, payload: EventPayload) -> ServerFrame {
    ServerFrame::Event {
        event: hespa_proto::SessionEvent {
            seq,
            session_id,
            ts: chrono::Utc::now(),
            payload,
        },
    }
}

fn bg_info(task_id: &str, task_type: &str) -> hespa_proto::BackgroundTaskInfo {
    hespa_proto::BackgroundTaskInfo {
        task_id: task_id.to_owned(),
        task_type: task_type.to_owned(),
        description: format!("{task_id} description"),
        subagent_type: None,
        start_time_ms: Some(1_000),
    }
}

fn live_update_status(current: &str, latest: Option<&str>, phase: UpdatePhase) -> UpdateStatus {
    UpdateStatus {
        current_version: current.to_owned(),
        latest_version: latest.map(str::to_owned),
        phase,
        install_method: InstallMethod::Standalone,
        auto_update: true,
        can_self_update: true,
        ..UpdateStatus::default()
    }
}

#[test]
fn live_task_state_tracks_snapshots_progress_finish_and_turn_end() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    let sid = Uuid::new_v4();
    let rev0 = app.tasks_rev;

    // Foreground subagent starts (durable).
    app.apply_server_frame(task_frame(
        sid,
        1,
        EventPayload::TaskStarted {
            task_id: "agent_fg".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            task_type: TASK_TYPE_AGENT.to_owned(),
            description: "Explore repo".to_owned(),
            subagent_type: Some("Explore".to_owned()),
            is_backgrounded: false,
        },
    ));
    assert_eq!(app.running_task_counts(sid), (1, 0));
    assert!(app.tasks_rev != rev0);

    // Background snapshot (ephemeral) lists a shell task; the foreground agent survives it.
    app.apply_server_frame(task_frame(
        sid,
        0,
        EventPayload::BackgroundTasksChanged {
            active_count: 1,
            tasks: vec![bg_info("bash_1", TASK_TYPE_BASH)],
        },
    ));
    assert_eq!(app.running_task_counts(sid), (1, 1));

    // Progress (ephemeral) updates last tool + tokens of the running agent.
    app.apply_server_frame(task_frame(
        sid,
        0,
        EventPayload::TaskProgress {
            task_id: "agent_fg".to_owned(),
            tool_use_id: Some("toolu_agent".to_owned()),
            description: "Reading files".to_owned(),
            last_tool_name: Some("Read".to_owned()),
            usage: hespa_proto::TaskUsage {
                total_tokens: Some(9_432),
                tool_uses: Some(1),
                duration_ms: Some(1_776),
            },
        },
    ));
    let overview = app.task_overview(sid);
    let agent = overview
        .running
        .iter()
        .find(|t| t.task_id == "agent_fg")
        .expect("agent running");
    assert_eq!(agent.last_tool_name.as_deref(), Some("Read"));
    assert_eq!(agent.usage.total_tokens, Some(9_432));
    assert_eq!(agent.activity.as_deref(), Some("Reading files"));

    // Ephemeral events never land in the transcript; durable ones do.
    let stored = app.events_by_session.get(&sid).map_or(0, Vec::len);
    assert_eq!(stored, 1);

    // Background shell finishes (durable) and the next snapshot drops it.
    app.apply_server_frame(task_frame(
        sid,
        2,
        EventPayload::TaskFinished {
            task_id: "bash_1".to_owned(),
            tool_use_id: None,
            status: "completed".to_owned(),
            summary: "done".to_owned(),
            output_file: None,
            usage: hespa_proto::TaskUsage::default(),
        },
    ));
    assert_eq!(app.running_task_counts(sid), (1, 0));
    let finished = app.task_overview(sid).finished;
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0].task_id, "bash_1");

    // Foreground agents cannot outlive their turn.
    app.apply_server_frame(task_frame(
        sid,
        3,
        EventPayload::TurnComplete {
            usage: hespa_proto::TurnUsage::default(),
            is_error: false,
            result_text: None,
        },
    ));
    assert_eq!(app.running_task_counts(sid), (0, 0));
}

#[test]
fn snapshot_after_replay_is_the_source_of_truth_for_background_tasks() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    let sid = Uuid::new_v4();
    let started = |task_id: &str| hespa_proto::SessionEvent {
        seq: 1,
        session_id: sid,
        ts: chrono::Utc::now(),
        payload: EventPayload::TaskStarted {
            task_id: task_id.to_owned(),
            tool_use_id: Some("toolu_bg".to_owned()),
            task_type: TASK_TYPE_AGENT.to_owned(),
            description: "Background agent".to_owned(),
            subagent_type: Some("general-purpose".to_owned()),
            is_backgrounded: true,
        },
    };
    app.apply_server_frame(ServerFrame::Replay {
        session_id: sid,
        events: vec![started("bg_agent")],
        pending_permissions: Vec::new(),
        window: None,
    });
    // History without `TaskFinished` and without a snapshot is "status unknown", not running.
    assert_eq!(app.running_task_counts(sid), (0, 0));

    // The fresh snapshot sent after the Subscribe replay marks it running.
    app.apply_server_frame(task_frame(
        sid,
        0,
        EventPayload::BackgroundTasksChanged {
            active_count: 1,
            tasks: vec![bg_info("bg_agent", TASK_TYPE_AGENT)],
        },
    ));
    assert_eq!(app.running_task_counts(sid), (1, 0));
    let overview = app.task_overview(sid);
    // Metadata from the replayed `TaskStarted` is preserved alongside the snapshot entry.
    assert_eq!(overview.running[0].task_id, "bg_agent");

    // A later snapshot without it (older engine: count only) drops it again.
    app.apply_server_frame(task_frame(
        sid,
        0,
        EventPayload::BackgroundTasksChanged {
            active_count: 2,
            tasks: Vec::new(),
        },
    ));
    let overview = app.task_overview(sid);
    assert!(overview.running.is_empty());
    assert_eq!(overview.unlisted_active, 2);
    assert_eq!(overview.running_counts(), (0, 2));
}

#[test]
fn task_helpers_format_outcomes_and_indicator_text() {
    assert_eq!(task_outcome("completed"), TaskOutcome::Completed);
    assert_eq!(task_outcome("killed"), TaskOutcome::Stopped);
    assert_eq!(task_outcome("lost"), TaskOutcome::Lost);
    assert_eq!(task_outcome("failed"), TaskOutcome::Failed);
    assert_eq!(task_outcome("something_new"), TaskOutcome::Failed);
    assert_eq!(task_type_label("local_agent"), "subagent");
    assert_eq!(task_type_label("local_bash"), "background");
    assert_eq!(task_type_label("remote_agent"), "remote agent");
    assert_eq!(format_task_duration(6_017), "6.0s");
    assert_eq!(format_task_duration(72_000), "1m12s");
    assert_eq!(
        running_indicator_text(2, 1).as_deref(),
        Some("2 subagents · 1 background")
    );
    assert_eq!(running_indicator_text(1, 0).as_deref(), Some("1 subagent"));
    assert_eq!(running_indicator_text(0, 0), None);
    assert!(is_agent_tool("Agent"));
    assert!(is_agent_tool("Task"));
    assert!(!is_agent_tool("Bash"));
}

#[test]
fn compare_versions_handles_prefix_prerelease_and_garbage() {
    use std::cmp::Ordering;
    assert_eq!(compare_versions("0.5.0", "0.4.9"), Some(Ordering::Greater));
    assert_eq!(compare_versions("v0.4.0", "0.4.0"), Some(Ordering::Equal));
    assert_eq!(compare_versions("0.10.0", "0.9.3"), Some(Ordering::Greater));
    assert_eq!(
        compare_versions("0.5.0-rc.1", "0.5.0"),
        Some(Ordering::Less)
    );
    assert_eq!(compare_versions("1", "0.9.9"), Some(Ordering::Greater));
    assert_eq!(compare_versions("nightly", "0.4.0"), None);
    assert_eq!(display_version("v0.5.0"), "v0.5.0");
    assert_eq!(display_version("0.5.0"), "v0.5.0");
    assert_eq!(next_minor_version("0.4.2"), "0.5.0");
}

#[test]
fn update_status_frame_drives_badge_and_actions() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    assert_eq!(app.update_badge(), None);

    app.apply_server_frame(ServerFrame::UpdateStatus {
        status: live_update_status(TUI_VERSION, Some("99.0.0"), UpdatePhase::Available),
    });
    assert_eq!(
        app.update_badge(),
        Some(UpdateBadge::Available("v99.0.0".to_owned()))
    );
    assert_eq!(
        app.update_actions(),
        vec![
            UpdateAction::UpdateNow,
            UpdateAction::CheckAgain,
            UpdateAction::ToggleAuto
        ]
    );
    assert_eq!(
        app.update_action_label(UpdateAction::ToggleAuto),
        "Automatic updates: on"
    );

    for phase in [
        UpdatePhase::Downloading,
        UpdatePhase::WaitingForIdle,
        UpdatePhase::Applying,
    ] {
        app.apply_update_status(live_update_status(TUI_VERSION, Some("99.0.0"), phase));
        assert_eq!(app.update_badge(), Some(UpdateBadge::Updating));
        assert!(!app.update_actions().contains(&UpdateAction::UpdateNow));
    }
    app.apply_update_status(live_update_status(TUI_VERSION, None, UpdatePhase::Error));
    assert_eq!(app.update_badge(), Some(UpdateBadge::Error));
    for phase in [
        UpdatePhase::UpToDate,
        UpdatePhase::Disabled,
        UpdatePhase::Idle,
        UpdatePhase::Checking,
    ] {
        app.apply_update_status(live_update_status(TUI_VERSION, None, phase));
        assert_eq!(app.update_badge(), None, "{phase:?} must stay quiet");
    }
    app.apply_update_status(live_update_status(TUI_VERSION, None, UpdatePhase::Disabled));
    assert!(app.update_actions().is_empty());

    // Package-managed installs offer the manual command instead of "Update now".
    let mut managed = live_update_status(TUI_VERSION, Some("99.0.0"), UpdatePhase::Available);
    managed.can_self_update = false;
    managed.install_method = InstallMethod::Cargo;
    managed.manual_command = Some("cargo install hespa-cli --locked".to_owned());
    app.apply_update_status(managed);
    assert_eq!(
        app.update_actions(),
        vec![
            UpdateAction::CopyCommand,
            UpdateAction::CheckAgain,
            UpdateAction::ToggleAuto
        ]
    );
}

#[test]
fn whats_new_opens_once_waits_for_free_screen_and_acks() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    let mut status = live_update_status(TUI_VERSION, None, UpdatePhase::UpToDate);
    status.just_updated = Some(AppliedUpdate {
        from_version: "0.0.1".to_owned(),
        to_version: TUI_VERSION.to_owned(),
        release_notes: Some("- Faster".to_owned()),
        release_url: None,
    });

    // Another dialog is open: the notice waits instead of stealing focus.
    app.modal = Modal::Help;
    app.apply_server_frame(ServerFrame::UpdateStatus {
        status: status.clone(),
    });
    assert_eq!(app.modal, Modal::Help);
    assert!(app.whats_new_pending);
    app.modal = Modal::None;
    app.advance_motion(16);
    assert_eq!(app.modal, Modal::WhatsNew { scroll: 0 });

    // Dismissing clears the notes locally and requests a daemon ack in live mode.
    assert!(app.ack_whats_new_local());
    assert_eq!(app.modal, Modal::None);
    assert!(
        app.update_status
            .as_ref()
            .is_some_and(|s| s.just_updated.is_none())
    );

    // A stale re-broadcast of the same notes does not reopen the notice.
    app.apply_update_status(status.clone());
    assert_eq!(app.modal, Modal::None);
    assert!(!app.whats_new_pending);

    // Another client acknowledged: our open copy closes.
    app.whats_new_seen = None;
    app.apply_update_status(status.clone());
    assert_eq!(app.modal, Modal::WhatsNew { scroll: 0 });
    status.just_updated = None;
    app.apply_update_status(status);
    assert_eq!(app.modal, Modal::None);

    // Demo mode never sends an ack.
    let mut demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert!(!demo.ack_whats_new_local());
}

#[test]
fn version_mismatch_detects_direction_auto_update_and_dismissal() {
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    // Not connected and no status: nothing to compare against.
    assert_eq!(app.version_mismatch(), None);

    app.apply_update_status(live_update_status(TUI_VERSION, None, UpdatePhase::UpToDate));
    assert_eq!(app.version_mismatch(), None);

    app.apply_update_status(live_update_status("99.0.0", None, UpdatePhase::UpToDate));
    let newer = app.version_mismatch();
    assert_eq!(
        newer,
        Some(VersionMismatch::DaemonNewer {
            daemon: "99.0.0".to_owned()
        })
    );
    assert!(
        newer
            .as_ref()
            .is_some_and(|m| m.message().contains("restart the TUI"))
    );

    let mut older = live_update_status("0.0.1", None, UpdatePhase::UpToDate);
    app.apply_update_status(older.clone());
    let notice = app.visible_version_notice();
    assert!(notice.as_ref().is_some_and(|m| {
        m.message() == "Daemon still runs v0.0.1 — it restarts automatically when idle"
    }));
    assert!(app.update_actions().contains(&UpdateAction::DismissNotice));

    assert!(app.dismiss_version_notice());
    assert_eq!(app.visible_version_notice(), None);
    assert!(!app.update_actions().contains(&UpdateAction::DismissNotice));

    // Turning auto-update off changes the advice, so the notice comes back.
    older.auto_update = false;
    app.apply_update_status(older);
    assert!(app.visible_version_notice().is_some_and(|m| {
        m.message()
            .contains("hespa daemon stop && hespa daemon start")
    }));

    // Old daemons without `UpdateStatus` still get the HelloAck version compared.
    let mut legacy = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    legacy.connected = true;
    legacy.daemon_version = "0.0.1".to_owned();
    assert!(matches!(
        legacy.version_mismatch(),
        Some(VersionMismatch::TuiNewer { .. })
    ));

    // Demo mode: an update is available, but versions match.
    let demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    assert_eq!(demo.version_mismatch(), None);
    assert!(matches!(
        demo.update_badge(),
        Some(UpdateBadge::Available(_))
    ));
    assert!(
        demo.update_status
            .as_ref()
            .and_then(|s| s.release_notes.as_deref())
            .is_some_and(|n| n.contains("Highlights"))
    );
}

#[test]
fn pager_shows_the_full_diff_and_output_and_searches_with_wraparound() {
    use crate::app::pager::tool_pager_lines;
    use crate::app::{OutputPager, PagerLineKind};

    let old: String = (0..40).map(|i| format!("line {i}\n")).collect();
    let new: String = (0..40).map(|i| format!("LINE {i}\n")).collect();
    let input = serde_json::json!({"file_path": "src/a.rs", "old_string": old, "new_string": new});
    let output: String = (0..50).map(|i| format!("out {i}\n")).collect();
    let lines = tool_pager_lines("Edit", &input, Some((&output, false)));
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.kind == PagerLineKind::Removed)
            .count(),
        40
    );
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.kind == PagerLineKind::Added)
            .count(),
        40
    );
    assert!(lines.iter().any(|l| l.text == "out 49"));

    let mut pager = OutputPager::new("Edit", lines);
    pager.scroll = 5;
    pager.set_query("line 3");
    // "line 3", "line 30".."line 39" (case-insensitive: also "LINE 3x").
    assert_eq!(pager.matches.len(), 22);
    assert!(pager.scroll >= 5);
    let first = pager.current_match;
    for _ in 0..22 {
        assert!(pager.step_match(true));
    }
    assert_eq!(pager.current_match, first);
    assert!(pager.step_match(false));
    pager.set_query("");
    assert!(pager.matches.is_empty());
    assert!(!pager.step_match(true));
    pager.scroll_by(10_000);
    assert_eq!(pager.scroll, pager.max_scroll());

    let text = pager.plain_text();
    assert!(text.contains("- line 0\n"));
    assert!(text.contains("+ LINE 0\n"));
    assert!(text.ends_with("out 49\n"));
}

#[test]
fn pager_falls_back_to_pretty_json_and_marks_errors() {
    use crate::app::PagerLineKind;
    use crate::app::pager::tool_pager_lines;
    let lines = tool_pager_lines(
        "Bash",
        &serde_json::json!({"command": "false"}),
        Some(("boom\nbang", true)),
    );
    assert!(
        lines
            .iter()
            .any(|l| l.text.contains("\"command\": \"false\""))
    );
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.kind == PagerLineKind::Error)
            .count(),
        2
    );
    let pending = tool_pager_lines("Bash", &serde_json::json!({}), None);
    assert!(pending.iter().any(|l| l.text == "(no result yet)"));
}

#[test]
fn epic_slash_subcommands_parse_report_settings_and_plain_specs() {
    assert_eq!(
        parse_slash_command("/epic report"),
        Some(SlashCommand::EpicReport(None))
    );
    assert_eq!(
        parse_slash_command("/epic report  project-x "),
        Some(SlashCommand::EpicReport(Some("project-x".to_owned())))
    );
    assert_eq!(
        parse_slash_command("/epic settings"),
        Some(SlashCommand::BoardSettings(None))
    );
    assert_eq!(
        parse_slash_command("/epic settings web"),
        Some(SlashCommand::BoardSettings(Some("web".to_owned())))
    );
    assert_eq!(
        parse_slash_command("/epic Add OAuth2 PKCE login"),
        Some(SlashCommand::Epic("Add OAuth2 PKCE login".to_owned()))
    );
    assert!(
        PALETTE_COMMANDS
            .iter()
            .any(|c| c.action == CommandAction::EpicReport)
    );
    assert!(
        PALETTE_COMMANDS
            .iter()
            .any(|c| c.action == CommandAction::BoardSettings)
    );
}

#[test]
fn epic_report_job_action_resolves_labels_and_round_trips_into_edit_modal() {
    let app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    let idx = JOB_ACTION_CHOICES
        .iter()
        .position(|c| *c == JobActionChoice::EpicReport)
        .unwrap();
    assert_eq!(JobActionChoice::EpicReport.label(), "Epic Report");
    assert_eq!(
        app.resolve_modal_job_action(idx, "  project-x ", None),
        Ok(JobAction::EpicReport {
            board: Some("project-x".to_owned())
        })
    );
    assert_eq!(
        app.resolve_modal_job_action(idx, "", None),
        Ok(JobAction::EpicReport { board: None })
    );
    assert_eq!(
        JobActionChoice::from_action(&JobAction::EpicReport { board: None }),
        idx
    );
}

#[test]
fn kanban_ship_helpers_summarize_state_and_convert_board_settings() {
    use hespa_proto::{
        KanbanBoardSettings, KanbanCiState, KanbanMergeState, KanbanShipMode, KanbanStatus,
        KanbanWorkspaceMode,
    };
    use kanban_ship::{
        board_settings_from_form, board_settings_mode, can_merge, can_review, can_ship,
        findings_from_input, ship_summary,
    };

    let now = chrono::Utc::now();
    let mut task = KanbanTask {
        id: Uuid::new_v4(),
        board: "default".to_owned(),
        title: "Task".to_owned(),
        body: String::new(),
        status: KanbanStatus::Review,
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::Worktree,
        worktree_path: None,
        session_id: None,
        pr_url: None,
        goal_mode: false,
        quality_gate_cmd: None,
        parent_ids: Vec::new(),
        artifacts: Vec::new(),
        retries: 0,
        max_retries: 2,
        last_error: None,
        ship: Default::default(),
        created_at: now,
        updated_at: now,
    };
    assert_eq!(ship_summary(&task, 2), None);
    assert!(can_review(&task) && can_ship(&task) && !can_merge(&task));

    task.status = KanbanStatus::AwaitingCi;
    task.ship.pr_number = Some(7);
    task.ship.ci = KanbanCiState::Failing;
    task.ship.failing_checks = vec!["lint".to_owned(), "test".to_owned(), "docs".to_owned()];
    task.ship.merge = KanbanMergeState::Failed;
    task.ship.review_rounds = 2;
    assert_eq!(
        ship_summary(&task, 2).as_deref(),
        Some("PR #7 · CI failing: lint, test +1 · merge failed · review rounds 2")
    );
    assert!(!can_review(&task) && !can_ship(&task) && can_merge(&task));

    assert_eq!(
        findings_from_input("  - first\n\n* second \n   "),
        vec!["first".to_owned(), "second".to_owned()]
    );

    let settings = KanbanBoardSettings {
        board: "web".to_owned(),
        ship: Some(KanbanShipMode::None),
        auto_merge: Some(false),
        draft: None,
        labels: Some(vec!["a".to_owned(), "b".to_owned()]),
        max_review_rounds: Some(0),
        max_ci_fix_rounds: None,
        auto_approve_plan: Some(true),
        max_conflict_rounds: Some(0),
        gate_integrity: Some(hespa_proto::KanbanGateIntegrityMode::Fail),
    };
    let mode = board_settings_mode(&settings);
    assert_eq!(board_settings_from_form(&mode), Some(Ok(settings)));
    assert_eq!(board_settings_from_form(&KanbanModalMode::Browse), None);
}

#[test]
fn ship_helpers_summarize_feedback_ci_batches_and_integrity() {
    use super::kanban_ship::{
        ci_batch_summary, feedback_items, feedback_summary, integrity_summary, ship_summary,
    };
    use hespa_proto::{
        KanbanCiBatch, KanbanCiRun, KanbanPrFeedback, KanbanPrFeedbackKind, KanbanShipState,
        KanbanWorkspaceMode,
    };

    let now = chrono::Utc::now();
    let mut ship = KanbanShipState::default();
    assert_eq!(feedback_summary(&ship), None);
    assert_eq!(ci_batch_summary(&ship), None);
    assert_eq!(integrity_summary(&ship), None);
    let fb = |id: u64, author: &str, path: Option<&str>| KanbanPrFeedback {
        id,
        kind: KanbanPrFeedbackKind::ReviewComment,
        author: author.to_owned(),
        body: "Rename this\nmore".to_owned(),
        path: path.map(str::to_owned),
        line: path.map(|_| 4),
        url: None,
        received_at: now,
    };
    ship.pr_feedback = vec![fb(1, "alice", Some("src/a.rs"))];
    ship.pr_feedback_sent = vec![fb(2, "bob", None)];
    ship.pr_feedback_rounds = 1;
    ship.pr_feedback_replied = 3;
    assert_eq!(
        feedback_summary(&ship).as_deref(),
        Some("1 collecting · 1 with the coder · 1 round · 3 answered")
    );
    assert_eq!(
        feedback_items(&ship, 5),
        vec!["@alice src/a.rs:4: Rename this", "@bob: Rename this"]
    );
    ship.ci_batch = Some(KanbanCiBatch {
        head_sha: "0123456789".to_owned(),
        runs: vec![KanbanCiRun {
            name: "ci".to_owned(),
            conclusion: "failure".to_owned(),
            run_id: None,
            url: None,
        }],
        owner_repo: None,
        first_at: now,
        last_at: now,
    });
    assert_eq!(
        ci_batch_summary(&ship).as_deref(),
        Some("1 failed run at 0123456: ci (one fix turn follows)")
    );
    ship.integrity_flags = vec!["a".to_owned(), "b".to_owned()];
    ship.integrity_accepted = vec!["a".to_owned()];
    assert_eq!(
        integrity_summary(&ship).as_deref(),
        Some("1 finding needs you")
    );
    ship.integrity_accepted.push("b".to_owned());
    assert_eq!(
        integrity_summary(&ship).as_deref(),
        Some("findings accepted by the operator")
    );
    ship.integrity_accepted.clear();
    let task = KanbanTask {
        id: Uuid::new_v4(),
        board: "web".to_owned(),
        title: "x".to_owned(),
        body: String::new(),
        status: KanbanStatus::Review,
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::Worktree,
        worktree_path: None,
        session_id: None,
        pr_url: None,
        goal_mode: false,
        quality_gate_cmd: None,
        parent_ids: Vec::new(),
        artifacts: Vec::new(),
        retries: 0,
        max_retries: 2,
        last_error: None,
        ship,
        created_at: now,
        updated_at: now,
    };
    assert_eq!(
        ship_summary(&task, 2).as_deref(),
        Some("integrity flags 2 · PR feedback 2")
    );
}

#[test]
fn epic_plan_commands_helpers_and_banner_selection() {
    use super::kanban_ship::{
        conflict_label, ship_summary, sorted_plans, split_reject_arg, stack_label,
    };
    use hespa_proto::{KanbanPlan, KanbanPlanStatus};

    assert_eq!(
        parse_slash_command("/epic plans"),
        Some(SlashCommand::EpicPlans)
    );
    assert_eq!(parse_slash_command("/plans"), Some(SlashCommand::EpicPlans));
    assert_eq!(
        parse_slash_command("/epic approve web"),
        Some(SlashCommand::EpicApprove(Some("web".to_owned())))
    );
    assert_eq!(
        parse_slash_command("/epic approve"),
        Some(SlashCommand::EpicApprove(None))
    );
    assert_eq!(
        parse_slash_command("/epic reject web too broad"),
        Some(SlashCommand::EpicReject(Some("web too broad".to_owned())))
    );

    let now = chrono::Utc::now();
    let plan = |board: &str, status: KanbanPlanStatus, mins: i64| KanbanPlan {
        board: board.to_owned(),
        status,
        session_id: None,
        task_count: 3,
        feedback: None,
        created_at: now,
        updated_at: now - chrono::Duration::minutes(mins),
    };
    let plans = vec![
        plan("old", KanbanPlanStatus::Approved, 1),
        plan("web", KanbanPlanStatus::Drafting, 2),
        plan("api", KanbanPlanStatus::Pending, 30),
    ];
    let order: Vec<&str> = sorted_plans(&plans)
        .iter()
        .map(|p| p.board.as_str())
        .collect();
    assert_eq!(order, vec!["api", "web", "old"]);

    // The first word is a board only when such a plan exists.
    assert_eq!(
        split_reject_arg(Some("web split it"), &plans, "default"),
        ("web".to_owned(), Some("split it".to_owned()))
    );
    assert_eq!(
        split_reject_arg(Some("split it"), &plans, "default"),
        ("default".to_owned(), Some("split it".to_owned()))
    );
    assert_eq!(
        split_reject_arg(Some("web"), &plans, "default"),
        ("web".to_owned(), None)
    );
    assert_eq!(
        split_reject_arg(None, &plans, "default"),
        ("default".to_owned(), None)
    );

    // Banner: all boards → pending first; a board filter shows that board's open plan only.
    let mut app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/bots"));
    app.kanban_plans = plans;
    assert_eq!(
        app.banner_kanban_plan().map(|p| p.board.as_str()),
        Some("api")
    );
    assert_eq!(app.other_open_kanban_plans(), 1);
    app.kanban_board_filter = Some("web".to_owned());
    assert_eq!(
        app.banner_kanban_plan().map(|p| p.board.as_str()),
        Some("web")
    );
    app.kanban_board_filter = Some("old".to_owned());
    assert!(app.banner_kanban_plan().is_none());

    // Stack + conflict labels.
    let demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let stacked = demo
        .kanban_tasks
        .iter()
        .find(|t| t.ship.stack_parent.is_some())
        .unwrap();
    assert_eq!(
        stack_label(stacked, &demo.kanban_tasks).as_deref(),
        Some("stacked on Add retry backoff to webhook sender")
    );
    assert_eq!(
        stack_label(stacked, &[]).map(|s| s.len()),
        Some("stacked on ".len() + 8)
    );
    assert_eq!(
        conflict_label(stacked).as_deref(),
        Some("conflict rounds 1")
    );
    let mut resolving = stacked.clone();
    resolving.ship.resolving = true;
    resolving.ship.conflict_rounds = 2;
    assert_eq!(
        conflict_label(&resolving).as_deref(),
        Some("resolving conflict (round 2)")
    );
    assert!(
        ship_summary(&resolving, 2).is_some_and(
            |s| s.contains("resolving conflict (round 2) · stacked · integrity flags 1")
        )
    );
}

#[test]
fn demo_seeds_planned_tasks_pending_plan_and_needs_you_item() {
    use hespa_proto::{KanbanPlanStatus, KanbanStatus, NeedsYouKind};

    let app = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let planned = app
        .kanban_tasks
        .iter()
        .filter(|t| t.status == KanbanStatus::Planned)
        .count();
    assert_eq!(planned, 2);
    assert_eq!(app.kanban_plans.len(), 1);
    assert_eq!(app.kanban_plans[0].status, KanbanPlanStatus::Pending);
    assert_eq!(app.kanban_plans[0].task_count, 2);
    // Open counts include planned tasks, as the daemon's do.
    assert_eq!(app.effective_kanban_open_count(), 8);
    let item = app
        .needs_you
        .items
        .iter()
        .find(|i| i.kind == NeedsYouKind::KanbanPlan)
        .unwrap();
    assert_eq!(item.id, "plan:default");
    assert_eq!(item.kind.label(), "Epic plan");
    assert!(item.detail.contains("Design rate-limit config schema"));
}

#[test]
fn persona_sync_banner_warns_about_skipped_files_before_the_next_conversation_note() {
    use hespa_proto::{PersonaFileStatus, PersonaFileSync, PersonaSyncReport};
    let file = |name: &str, status| PersonaFileSync {
        file: name.to_owned(),
        path: format!("/ws/{name}"),
        status,
        detail: None,
    };
    let ok = PersonaSyncReport {
        files: vec![
            file("CLAUDE.md", PersonaFileStatus::Updated),
            file("AGENTS.md", PersonaFileStatus::Unchanged),
        ],
    };
    let banner = super::events::persona_sync_banner("coder", &ok);
    assert!(
        banner.contains(hespa_proto::PERSONA_NEXT_CONVERSATION_NOTE),
        "{banner}"
    );

    let skipped = PersonaSyncReport {
        files: vec![
            file("CLAUDE.md", PersonaFileStatus::Updated),
            file("GEMINI.md", PersonaFileStatus::HandEdited),
            file("AGENTS.md", PersonaFileStatus::Unmanaged),
        ],
    };
    let banner = super::events::persona_sync_banner("coder", &skipped);
    assert!(
        banner.starts_with("GEMINI.md was edited by hand"),
        "{banner}"
    );
    assert!(banner.contains("/ws/GEMINI.md"));
    assert!(banner.contains("(+1 more)"));
    assert!(banner.ends_with("/persona overwrite"));
}
