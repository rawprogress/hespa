use std::path::PathBuf;

use chrono::Utc;
use hespa_proto::{EventPayload, SessionEvent, SlashCommandInfo, TurnUsage};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::app::{
    Focus, HostsModalMode, LibraryModalMode, MemoryModalMode, Modal, PermissionRejectDraft,
    RoomsModalMode,
};
use crate::theme::Theme;

fn render_to_string(width: u16, height: u16, state: &AppState) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw(f, state)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect()
}

fn assert_clean_macos_ui(rendered: &str) {
    assert!(
        !rendered.chars().any(is_cjk_or_kana),
        "unexpected CJK/Kana character in UI output"
    );
    let forbidden_prefix = ["Al", "t+"].concat();
    assert!(
        !rendered
            .to_ascii_lowercase()
            .contains(&forbidden_prefix.to_ascii_lowercase()),
        "forbidden modifier label found in macOS UI output"
    );
}

#[test]
fn renders_demo_with_top_nav_tool_cards_diffs_engine_tags_and_worktree_badge() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.expand_tools = true;
    let rendered = render_to_string(124, 60, &state);
    assert!(rendered.contains("HESPA"));
    // Clickable Workspace Dock items in the borderless Sidebar (including Playbooks, Kanban & Hooks)
    for nav in [
        "Chat",
        "Kanban 8",
        "Playbooks",
        "Memory",
        "Rooms",
        "Jobs",
        "Inbox 3",
        "Audit",
        "Hooks",
        "Hosts",
    ] {
        assert!(
            rendered.contains(nav),
            "missing workspace dock item `{nav}`"
        );
    }
    assert!(rendered.contains("AGENTS"));
    assert!(rendered.contains("WORKSPACE"));
    assert!(rendered.contains("architect"));
    assert!(rendered.contains("claude"));
    assert!(rendered.contains("codex"));
    assert!(rendered.contains("agy"));
    assert!(!rendered.contains("gemini"));
    assert!(rendered.contains("⎇"));
    assert!(rendered.contains("Thought (1.2s)"));
    assert!(rendered.contains("✓ Bash · cargo test --workspace"));
    assert!(rendered.contains("✓ Edit · crates/hespa-daemon/src/server.rs"));
    assert!(rendered.contains("mcp_http_handler"));
    assert!(rendered.contains("╭─  rust "));
    assert!(rendered.contains("Permission · Write"));
    assert!(rendered.contains("/ commands"));
    assert!(rendered.contains("Ctrl+K menu"));
    assert!(rendered.contains("Ctrl+P inbox"));
    assert!(rendered.contains("Tab focus"));
    assert_clean_macos_ui(&rendered);
}

#[test]
fn renders_individual_tool_card_expansion_without_expanding_siblings() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.expand_tools = false;

    let collapsed = render_to_string(120, 60, &state);
    assert!(collapsed.contains("▸ ✓ Bash · cargo test --workspace"));
    assert!(collapsed.contains("▸ ✓ Edit · crates/hespa-daemon/src/server.rs"));
    assert!(!collapsed.contains("mcp_http_handler"));
    assert!(!collapsed.contains("24 passed; 0 failed"));

    // Expand ONLY the Edit card.
    state.toggle_tool_card("toolu_demo_edit");
    let edit_only = render_to_string(120, 60, &state);
    assert!(edit_only.contains("▸ ✓ Bash · cargo test --workspace"));
    assert!(edit_only.contains("▾ ✓ Edit · crates/hespa-daemon/src/server.rs"));
    assert!(edit_only.contains("mcp_http_handler"));
    assert!(!edit_only.contains("24 passed; 0 failed"));
    assert_clean_macos_ui(&edit_only);
}

#[test]
fn renders_empty_chat_quick_actions_for_new_session_and_empty_workspace() {
    // 0 bots -> clean empty state with New Bot & Setup Wizard quick actions
    let empty_app = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    let no_bots = render_to_string(110, 30, &empty_app);
    assert!(no_bots.contains("No bots yet"));
    assert!(no_bots.contains("New Bot"));
    assert!(no_bots.contains("Setup Wizard"));
    assert_clean_macos_ui(&no_bots);

    // Active session with 0 events -> quick actions instead of dead blank screen
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.insert(sid, Vec::new());
    state.pending_permissions.remove(&sid);
    let empty_chat = render_to_string(110, 32, &state);
    assert!(empty_chat.contains("QUICK ACTIONS"));
    assert!(empty_chat.contains("New Thread"));
    assert!(empty_chat.contains("Worktree Thread"));
    assert!(empty_chat.contains("Switch Model"));
    assert!(empty_chat.contains("Memory"));
    assert!(empty_chat.contains("War-Rooms"));
    assert_clean_macos_ui(&empty_chat);
}

#[test]
fn renders_live_slash_command_autocomplete_popup_with_claude_tags_and_scroll_counter() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.engine_slash_commands = vec![
        SlashCommandInfo {
            name: "compact".to_owned(),
            description: "Compact conversation context".to_owned(),
            argument_hint: String::new(),
        },
        SlashCommandInfo {
            name: "ship-pr".to_owned(),
            description: "Run checks and open PR".to_owned(),
            argument_hint: "<branch>".to_owned(),
        },
    ];
    state.focus = Focus::Composer;
    state.composer_set("/");

    let all_popup = render_to_string(114, 34, &state);
    // >10 commands -> shows scroll counter `1–10 of N`
    assert!(all_popup.contains("Commands · 1–10 of "));
    assert!(all_popup.contains("/model"));
    assert!(all_popup.contains("/goal"));
    assert!(all_popup.contains("/kanban"));
    assert!(all_popup.contains("hespa"));
    assert_clean_macos_ui(&all_popup);

    state.composer_set("/ship");
    let skill_popup = render_to_string(114, 34, &state);
    assert!(skill_popup.contains("/ship-pr"));
    assert!(skill_popup.contains("Run checks and open PR"));
    assert!(skill_popup.contains("claude"));
    assert_clean_macos_ui(&skill_popup);

    state.composer_set("/wo");
    let filtered_popup = render_to_string(114, 34, &state);
    assert!(filtered_popup.contains("/worktree"));
    assert!(filtered_popup.contains("Parallel git thread"));
    assert!(!filtered_popup.contains("Create bot"));

    state.composer_set("/ho");
    let hosts_popup = render_to_string(114, 34, &state);
    assert!(hosts_popup.contains("/hosts"));
    assert!(hosts_popup.contains("Remote Tailscale hosts"));
}

#[test]
fn renders_two_step_guided_onboarding_flow() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.open_onboarding();

    let step1 = render_to_string(100, 30, &state);
    assert!(step1.contains("Onboarding"));
    assert!(step1.contains("Step 1 of 3 · Engines"));
    assert!(step1.contains("4 ready"));
    assert!(step1.contains("ACP agent"));
    assert!(step1.contains("Claude Code"));
    assert!(step1.contains("Codex CLI"));
    assert!(!step1.contains("Gemini CLI"));
    assert!(step1.contains("Antigravity CLI"));
    assert!(step1.contains("● ready"));
    assert!(step1.contains("t cycle theme"));
    assert!(step1.contains("hespa onboard"));
    assert_clean_macos_ui(&step1);

    if let Modal::Onboarding { step, .. } = &mut state.modal {
        *step = 1;
    }
    let step2 = render_to_string(100, 30, &state);
    assert!(step2.contains("Onboarding"));
    assert!(step2.contains("Step 2 of 3 · First Bot"));
    assert!(step2.contains("main"));
    assert!(step2.contains("Claude Code"));
    assert!(step2.contains("bypassPermissions"));
    assert_clean_macos_ui(&step2);
}

#[test]
fn renders_structured_main_menu_with_categories_and_filter() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::CommandPalette {
        query: String::new(),
        selected: 0,
    };
    let menu_out = render_to_string(110, 32, &state);
    assert!(menu_out.contains("Menu"));
    assert!(menu_out.contains("WORKSPACE"));
    assert!(menu_out.contains("AUTOMATION"));
    assert!(menu_out.contains("NETWORK"));
    assert!(menu_out.contains("SYSTEM"));
    assert!(menu_out.contains("Parallel Worktree Thread"));
    assert!(menu_out.contains("Remote Tailscale Hosts"));
    assert_clean_macos_ui(&menu_out);

    state.modal = Modal::CommandPalette {
        query: "quota".to_owned(),
        selected: 0,
    };
    let filtered = render_to_string(110, 32, &state);
    assert!(filtered.contains("Quota & Spend"));
    assert_clean_macos_ui(&filtered);
}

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
    let quota_out = render_to_string(110, 32, &state);
    assert!(quota_out.contains("Quota"));
    assert!(quota_out.contains("24%"));
    assert!(quota_out.contains("89.2%"));
    assert!(quota_out.contains("$0.1425"));
    assert!(quota_out.contains("architect"));

    for view in [&with_pill, &hosts_out, &knowledge_out, &quota_out] {
        assert_clean_macos_ui(view);
    }
}

#[test]
fn unified_tool_card_shows_pending_success_and_error_states() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let now = Utc::now();
    state.events_by_session.insert(
        sid,
        vec![
            SessionEvent {
                seq: 1,
                session_id: sid,
                ts: now,
                payload: EventPayload::ToolCall {
                    tool_use_id: "t_pending".to_owned(),
                    tool_name: "Bash".to_owned(),
                    input: json!({"command": "cargo check"}),
                },
            },
            SessionEvent {
                seq: 2,
                session_id: sid,
                ts: now,
                payload: EventPayload::ToolCall {
                    tool_use_id: "t_err".to_owned(),
                    tool_name: "Bash".to_owned(),
                    input: json!({"command": "cargo clippy"}),
                },
            },
            SessionEvent {
                seq: 3,
                session_id: sid,
                ts: now,
                payload: EventPayload::ToolResult {
                    tool_use_id: "t_err".to_owned(),
                    content: "error[E0308]: mismatched types".to_owned(),
                    is_error: true,
                },
            },
        ],
    );

    state.expand_tools = false;
    let rendered = render_to_string(110, 30, &state);
    assert!(rendered.contains("⠋ Bash · cargo check"));
    assert!(rendered.contains("✕ Bash · cargo clippy"));
    assert!(rendered.contains("error[E0308]: mismatched types"));
}

#[test]
fn hides_sidebar_automatically_below_88_columns() {
    let state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let narrow = render_to_string(80, 30, &state);
    assert!(!narrow.contains("AGENTS"));
    assert_eq!(state.last_sidebar_area.get().width, 0);

    let wide = render_to_string(100, 30, &state);
    assert!(wide.contains("AGENTS"));
    assert!(wide.contains("WORKSPACE"));
    assert!(state.last_sidebar_area.get().width > 0);
}

#[test]
fn wrapped_line_scrolling_tracks_exact_max_scroll_and_offsets() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let now = Utc::now();
    let long_para = "word ".repeat(120);
    state.events_by_session.insert(
        sid,
        vec![
            SessionEvent {
                seq: 1,
                session_id: sid,
                ts: now,
                payload: EventPayload::UserMessage {
                    steered: false,
                    delivery_id: Uuid::new_v4(),
                    text: "TOP_MARKER_START".to_owned(),
                    attachments: Vec::new(),
                },
            },
            SessionEvent {
                seq: 2,
                session_id: sid,
                ts: now,
                payload: EventPayload::AssistantText {
                    text: format!("{long_para}\n\nBOTTOM_MARKER_END"),
                    thinking_duration_ms: None,
                },
            },
            SessionEvent {
                seq: 3,
                session_id: sid,
                ts: now,
                payload: EventPayload::TurnComplete {
                    usage: TurnUsage::default(),
                    is_error: false,
                    result_text: None,
                },
            },
        ],
    );

    let at_bottom = render_to_string(80, 20, &state);
    assert!(at_bottom.contains("BOTTOM_MARKER_END"));
    let max_scroll = state.last_max_scroll.get();
    assert!(max_scroll > 5, "expected wrapped lines to exceed viewport");

    state.scroll_up(max_scroll + 50);
    assert_eq!(state.scroll_offset, max_scroll);
    let at_top = render_to_string(80, 20, &state);
    assert!(at_top.contains("TOP_MARKER_START"));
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
        },
    };
    let mem_form = render_to_string(120, 34, &state);
    assert!(mem_form.contains("+ Remember"));
    assert!(mem_form.contains("Subject"));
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
        review_comments: Vec::new(),
        typing_comment: false,
        comment_input: String::new(),
    };
    let diff_out = render_to_string(120, 34, &state);
    assert!(diff_out.contains("Diff"));
    assert!(diff_out.contains("+new_call()"));
    assert!(diff_out.contains("-old_call()"));
    assert!(diff_out.contains("p open-PR"));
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
fn renders_remote_stream_reject_with_reason_mouse_off_and_copy_code_popup() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    let remote_sid = state
        .remote_sessions
        .values()
        .flat_map(|l| l.iter())
        .next()
        .unwrap()
        .id;
    state.active_remote = Some(("studio-m4".to_owned(), "builder".to_owned(), remote_sid));
    state.mouse_capture_enabled = false;
    let remote_out = render_to_string(140, 34, &state);
    assert!(remote_out.contains("remote builder@studio-m4"));
    assert!(remote_out.contains("14.2s"));
    assert!(remote_out.contains("mouse off"));
    assert_clean_macos_ui(&remote_out);

    state.active_remote = None;
    let perm = state.active_pending_permission().unwrap().clone();
    state.permission_reject = Some(PermissionRejectDraft {
        session_id: perm.session_id,
        request_id: perm.request_id,
        reason: "edit src instead".to_owned(),
    });
    let reject_out = render_to_string(120, 34, &state);
    assert!(reject_out.contains("Reject reason:"));
    assert!(reject_out.contains("edit src instead"));
    assert_clean_macos_ui(&reject_out);

    state.permission_reject = None;
    state.focus = Focus::Composer;
    state.composer_set("/copy");
    let copy_popup = render_to_string(120, 34, &state);
    assert!(copy_popup.contains("/copy code"));
    assert!(copy_popup.contains("Copy last code block"));
    assert_clean_macos_ui(&copy_popup);
}

#[test]
fn renders_live_status_strip_and_model_effort_mode_pickers_clean_macos() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));

    let main_out = render_to_string(148, 34, &state);
    assert!(main_out.contains("claude-opus-5-5"));
    assert!(main_out.contains("effort: high"));
    assert!(main_out.contains("manual"));
    assert!(!main_out.contains("📎 Paste"));
    assert!(main_out.contains("Ctrl+L model  Ctrl+G effort  Shift+Tab mode"));
    assert_clean_macos_ui(&main_out);

    state.focus = Focus::Composer;
    state.composer_set("/");
    let slash_out = render_to_string(120, 34, &state);
    assert!(slash_out.contains("/model"));
    assert!(slash_out.contains("Switch model"));
    assert!(slash_out.contains("/effort"));
    assert!(slash_out.contains("Reasoning effort"));
    assert!(slash_out.contains("/mode"));
    assert!(slash_out.contains("Permission mode"));
    assert_clean_macos_ui(&slash_out);
    state.composer_clear();

    assert!(state.open_model_picker());
    let model_out = render_to_string(120, 34, &state);
    assert!(model_out.contains("Switch Model"));
    assert!(model_out.contains("default"));
    assert!(model_out.contains("opus"));
    assert!(model_out.contains("sonnet"));
    assert!(model_out.contains("haiku"));
    assert!(model_out.contains("claude-opus-5-5"));
    assert!(model_out.contains("claude-sonnet-4-6"));
    assert!(model_out.contains("claude-haiku-4-5"));
    assert!(model_out.contains("Custom"));
    assert_clean_macos_ui(&model_out);

    assert!(state.open_effort_picker());
    let effort_out = render_to_string(120, 34, &state);
    assert!(effort_out.contains("Reasoning Effort"));
    assert!(effort_out.contains("CLI default"));
    assert!(effort_out.contains("Fast, minimal"));
    assert!(effort_out.contains("Balanced"));
    assert!(effort_out.contains("Deep reasoning"));
    assert!(effort_out.contains("Extra deep"));
    assert!(effort_out.contains("Maximum budget"));
    assert_clean_macos_ui(&effort_out);

    assert!(state.open_mode_picker());
    let mode_out = render_to_string(120, 34, &state);
    assert!(mode_out.contains("Permission Mode"));
    assert!(mode_out.contains("bypassPermissions"));
    assert!(mode_out.contains("acceptEdits"));
    assert!(mode_out.contains("plan"));
    assert!(mode_out.contains("manual"));
    assert_clean_macos_ui(&mode_out);

    assert!(state.open_edit_bot_modal());
    if let Modal::EditBot { field, .. } = &mut state.modal {
        *field = 3;
    }
    let edit_out = render_to_string(120, 34, &state);
    assert!(edit_out.contains("Effort"));
    assert!(edit_out.contains("◀ high ▶"));
    assert_clean_macos_ui(&edit_out);
}

fn is_cjk_or_kana(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F | 0x30A0..=0x30FF | 0x4E00..=0x9FFF | 0x3400..=0x4DBF
    )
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
fn composer_soft_wraps_long_single_line_caps_at_5_rows_and_shows_scroll_indicator() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.focus = Focus::Composer;
    state.sidebar_visible = false;

    // Single long line with no newlines: at width 56 (inner width 54) this wraps across >6 visual lines.
    let long_prompt = (1..=8)
        .map(|idx| format!("segment-{idx:02}-alpha-beta-gamma-delta-epsilon-zeta"))
        .collect::<Vec<_>>()
        .join(" ");
    state.composer_set(&long_prompt);

    let backend = TestBackend::new(56, 26);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| draw(frame, &state)).unwrap();

    // Inner width was recorded as 50 (56 - 2 horizontal inset - 4 card padding) and exceeds 5 visual lines.
    assert_eq!(state.last_composer_inner_width.get(), 50);
    let layout = crate::app::layout_composer(&state.composer, state.composer_cursor, 50);
    assert!(
        layout.lines.len() > crate::app::COMPOSER_MAX_VISIBLE_LINES,
        "expected >5 visual lines, got {}",
        layout.lines.len()
    );

    let buf = terminal.backend().buffer();
    let rows: Vec<String> = (0..26)
        .map(|y| (0..56).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect();
    let expected_indicator = format!("↑ {}/{}", layout.lines.len(), layout.lines.len());
    let top_row = rows
        .iter()
        .position(|r| r.contains(&expected_indicator))
        .expect("composer top hairline row with scroll indicator");
    let rail_rows = rows[top_row + 1..]
        .iter()
        .take(5)
        .filter(|r| r.contains('▎'))
        .count();
    assert_eq!(
        rail_rows, 5,
        "elevated composer card must cap visible input rows at 5"
    );

    let out = rows.join("\n");
    assert!(
        out.contains("segment-08"),
        "tail near cursor must be visible inside the 5-line viewport:\n{out}"
    );
    assert!(
        !rows[top_row + 1..top_row + 6]
            .iter()
            .any(|r| r.contains("segment-01")),
        "earliest wrapped line should be scrolled above the 5-line viewport"
    );
    assert_clean_macos_ui(&out);
}

#[test]
fn bot_created_and_session_updated_sync_sidebar_live_without_stealing_active_chat() {
    use hespa_proto::{
        Attachment, AuthMode, Bot, EngineKind, PermissionMode, ReasoningEffort, ServerFrame,
        Session, SessionKind, SessionStatus,
    };

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let orig_bot_id = state.active_bot().unwrap().id;
    let orig_session_id = state.selected_session_id.unwrap();
    let orig_bot_count = state.bots.len();

    // Receive live MCP `bot_create` broadcast while viewing existing chat
    let now = Utc::now();
    let echo_id = Uuid::new_v4();
    let echo_main_id = Uuid::new_v4();
    let echo_bot = Bot {
        acp: None,
        id: echo_id,
        name: "echo".to_owned(),
        workspace_path: "/tmp/echo".to_owned(),
        engine: EngineKind::ClaudeCode,
        model: Some("claude-sonnet-4-6".to_owned()),
        effort: ReasoningEffort::Default,
        persona: "Echo helper".to_owned(),
        permissions: PermissionMode::BypassPermissions,
        auth_mode: AuthMode::default(),
        created_at: now,
    };
    let echo_main = Session {
        context: None,
        id: echo_main_id,
        bot_id: echo_id,
        kind: SessionKind::Main,
        engine_session_id: Uuid::new_v4(),
        title: "main".to_owned(),
        status: SessionStatus::Idle,
        parent_id: None,
        worktree_path: None,
        unread_count: 0,
        parked: None,
        pinned: false,
        archived: false,
        last_seq: 0,
        created_at: now,
        updated_at: now,
    };
    state.apply_server_frame(ServerFrame::BotCreated {
        bot: echo_bot.clone(),
        main_session: echo_main.clone(),
    });
    // Duplicate delivery must deduplicate cleanly
    state.apply_server_frame(ServerFrame::BotCreated {
        bot: echo_bot,
        main_session: echo_main,
    });

    assert_eq!(state.bots.len(), orig_bot_count + 1);
    assert_eq!(state.active_bot().unwrap().id, orig_bot_id);
    assert_eq!(state.selected_session_id, Some(orig_session_id));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("New bot `echo` created")
    );

    // Live MCP `thread_open` broadcast appears under its bot without stealing focus
    let bg_thread_id = Uuid::new_v4();
    state.apply_server_frame(ServerFrame::SessionUpdated {
        session: Session {
            context: None,
            id: bg_thread_id,
            bot_id: orig_bot_id,
            kind: SessionKind::Thread,
            engine_session_id: Uuid::new_v4(),
            title: "mcp-worker".to_owned(),
            status: SessionStatus::Idle,
            parent_id: Some(orig_session_id),
            worktree_path: None,
            unread_count: 0,
            parked: None,
            pinned: false,
            archived: false,
            last_seq: 0,
            created_at: now,
            updated_at: now,
        },
    });
    assert_eq!(state.selected_session_id, Some(orig_session_id));

    // Also attach both image + file chips and add a UserMessage with both attachment kinds
    state.pending_attachments.push(Attachment::File {
        path: "/tmp/spec.pdf".to_owned(),
        filename: "spec.pdf".to_owned(),
        media_type: "application/pdf".to_owned(),
        size_bytes: 1_536,
    });
    let next_seq = state.last_seq_for_session(orig_session_id) + 1;
    state
        .events_by_session
        .entry(orig_session_id)
        .or_default()
        .push(SessionEvent {
            seq: next_seq,
            session_id: orig_session_id,
            ts: now,
            payload: EventPayload::UserMessage {
                steered: false,
                delivery_id: Uuid::new_v4(),
                text: "Review these attachments".to_owned(),
                attachments: vec![
                    Attachment::Image {
                        path: "/tmp/shot.png".to_owned(),
                        media_type: "image/png".to_owned(),
                    },
                    Attachment::File {
                        path: "/tmp/report.pdf".to_owned(),
                        filename: "report.pdf".to_owned(),
                        media_type: "application/pdf".to_owned(),
                        size_bytes: 2_048,
                    },
                ],
            },
        });

    let out = render_to_string(124, 38, &state);
    assert!(
        out.contains("echo"),
        "new MCP bot must appear in sidebar:\n{out}"
    );
    assert!(
        out.contains("mcp-worker"),
        "new MCP thread must appear in sidebar:\n{out}"
    );
    assert!(out.contains("spec.pdf · 1.5 KB"));
    assert!(out.contains("[×]"));
    assert!(out.contains("shot.png"));
    assert!(out.contains("report.pdf · 2.0 KB"));
    assert_clean_macos_ui(&out);
}

#[test]
fn renders_ux_polish_focused_placeholder_scroll_badge_running_cue_and_light_theme() {
    // 1. Focused empty composer shows placeholder + Kanban/Goal quick actions in Light theme
    let mut state = AppState::new(
        Theme::resolve("light"),
        true,
        PathBuf::from("/tmp/hespa/bots"),
    );
    assert_eq!(state.theme.name, "light");
    state.focus = Focus::Composer;
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.insert(sid, Vec::new());
    state.pending_permissions.remove(&sid);

    let empty_view = render_to_string(120, 34, &state);
    assert!(
        empty_view.contains("Type a message, / for commands, or @ for context…"),
        "focused empty composer must display placeholder hint:\n{empty_view}"
    );
    assert!(empty_view.contains("Kanban Board"));
    assert!(empty_view.contains("Set Goal"));
    assert_clean_macos_ui(&empty_view);

    // 2. Scrolled-up chat displays jump-to-bottom indicator & running status shows Esc stop
    let mut demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    demo.expand_tools = true;
    demo.scroll_offset = 6;
    if let Some(sess) = demo
        .sessions_by_bot
        .values_mut()
        .flatten()
        .find(|s| Some(s.id) == demo.selected_session_id)
    {
        sess.status = hespa_proto::SessionStatus::Running;
    }
    let scrolled_view = render_to_string(120, 28, &demo);
    assert!(
        scrolled_view.contains("End to jump"),
        "scrolled-up chat must show jump-to-bottom badge:\n{scrolled_view}"
    );
    assert!(
        scrolled_view.contains("running")
            && scrolled_view.contains("Esc")
            && scrolled_view.contains("stop"),
        "running session must surface Esc stop cue in composer strip:\n{scrolled_view}"
    );
    assert_clean_macos_ui(&scrolled_view);
}

#[test]
fn renders_mini_gauge_braille_sparkline_and_four_phase_intro_morph() {
    use super::widgets::{render_braille_sparkline, render_mini_gauge};

    let t = Theme::neutral();
    let gauge = render_mini_gauge(0.625, 8, t.success, t.border);
    let gauge_text: String = gauge.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(gauge_text.chars().count(), 8);
    assert!(gauge_text.contains('█'));

    let spark = render_braille_sparkline(&[0.2, 0.5, 0.9, 1.0, 0.4], 6, t.accent_secondary);
    let spark_text: String = spark.spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(spark_text.chars().count(), 6);
    assert!(
        spark_text
            .chars()
            .all(|c| ('\u{2800}'..='\u{28FF}').contains(&c))
    );

    // Verify full intro sequence renders over the live workspace and morphs cleanly out.
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.start_intro();
    state.advance_motion(1500);
    let intro_frame = render_to_string(120, 34, &state);
    assert!(intro_frame.contains("██"));
    assert!(intro_frame.contains("autonomous agents · while you sleep"));
    assert!(intro_frame.contains("press any key to skip"));
    assert_clean_macos_ui(&intro_frame);

    state.advance_motion(1400);
    assert!(state.motion.intro.is_none());
    let settled = render_to_string(120, 34, &state);
    assert!(settled.contains("AGENTS"));
    assert!(settled.contains("WORKSPACE"));
}

#[test]
fn chat_cache_hits_during_streaming_and_scroll_up_never_poisons_short_chat() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.active_session_id().unwrap();

    // First draw warms the cache (1 miss, 0 hits).
    let _ = render_to_string(120, 34, &state);
    let (hits0, misses0) = state.chat_cache_stats();
    assert_eq!(hits0, 0);
    assert_eq!(misses0, 1);

    // Streaming delta updates at 60 FPS: transition idle -> streaming misses once,
    // then every subsequent token frame hits the history cache without re-parsing!
    state.stream_buffer.insert(sid, "Hello ".to_owned());
    let _ = render_to_string(120, 34, &state);
    let (hits1, misses1) = state.chat_cache_stats();

    for i in 0..5 {
        state.tick = state.tick.wrapping_add(1);
        state
            .stream_buffer
            .entry(sid)
            .and_modify(|s| s.push_str(&format!("token{i} ")));
        let out = render_to_string(120, 34, &state);
        assert!(out.contains(&format!("token{i}")));
    }
    let (hits2, misses2) = state.chat_cache_stats();
    assert_eq!(
        misses2, misses1,
        "streaming tokens must not re-parse history"
    );
    assert_eq!(
        hits2,
        hits1 + 5,
        "every streaming frame must hit history cache"
    );

    // Theme change invalidates cache cleanly.
    state.theme = Theme::light();
    let _ = render_to_string(120, 34, &state);
    let (_, misses3) = state.chat_cache_stats();
    assert_eq!(misses3, misses2 + 1);

    // Short chat (`last_max_scroll == 0`) must keep `scroll_offset == 0` when scrolling up.
    let mut empty_state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    let _ = render_to_string(120, 34, &empty_state);
    assert_eq!(empty_state.last_max_scroll.get(), 0);
    empty_state.scroll_up(10);
    assert_eq!(empty_state.scroll_offset, 0);
}

#[test]
fn needs_high_fps_clears_on_terminal_playbook_stage_and_tracks_kanban_and_small_intro() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanStatus, PlaybookIngestProgress, PlaybookSourceKind, ServerFrame};
    use uuid::Uuid;

    let mut state = AppState::new(Theme::neutral(), false, PathBuf::from("/tmp/hespa/bots"));
    assert!(!state.needs_high_fps());

    // Running playbook ingest enables 60 FPS; terminal "done" or "error" clears it cleanly.
    let job_id = Uuid::new_v4();
    state.apply_server_frame(ServerFrame::PlaybookIngestProgress {
        progress: PlaybookIngestProgress {
            job_id,
            playbook: "rust".to_owned(),
            target: "https://example.com".to_owned(),
            source_kind: PlaybookSourceKind::WebArticle,
            stage: "extracting".to_owned(),
            chapter_current: 1,
            chapter_total: 3,
            message: "Extracting chapter 1".to_owned(),
            output_path: None,
        },
    });
    assert!(state.playbook_progress.is_some());
    assert!(state.needs_high_fps());

    state.apply_server_frame(ServerFrame::PlaybookIngestProgress {
        progress: PlaybookIngestProgress {
            job_id,
            playbook: "rust".to_owned(),
            target: "https://example.com".to_owned(),
            source_kind: PlaybookSourceKind::WebArticle,
            stage: "done".to_owned(),
            chapter_current: 3,
            chapter_total: 3,
            message: "Complete".to_owned(),
            output_path: None,
        },
    });
    assert!(state.playbook_progress.is_none());
    assert!(!state.needs_high_fps());

    // Active Kanban view with a Running task keeps 60 FPS for live shimmer.
    let mut demo = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    demo.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    assert!(
        demo.kanban_tasks
            .iter()
            .any(|t| t.status == KanbanStatus::Running)
    );
    assert!(demo.needs_high_fps());

    // Auto-skip intro on tiny terminal < 24x10.
    state.start_intro();
    assert!(state.motion.intro.is_some());
    let _ = render_to_string(20, 8, &state);
    state.advance_motion(16);
    assert!(
        state.motion.intro.is_none(),
        "intro must auto-skip when terminal < 24x10"
    );
}

#[test]
fn renders_narrow_bot_pill_rooms_multiline_markdown_and_kanban_column_overflow() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanStatus, KanbanTask, KanbanWorkspaceMode, RoomMessage};
    use uuid::Uuid;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    // Narrow <88 header shows clickable active bot pill.
    let narrow = render_to_string(76, 24, &state);
    assert!(
        narrow.contains("@architect ▾"),
        "narrow header must display active bot switcher pill:\n{narrow}"
    );
    assert!(state.last_header_bot_pill_rect.get().width > 0);

    // Rooms renders multi-line Markdown without truncating to 1 line.
    if let Some(room) = state.rooms.first().cloned() {
        state.room_messages.entry(room.id).or_default().push(RoomMessage {
            id: 99,
            room_id: room.id,
            sender: "architect".to_owned(),
            sender_bot_id: state.bots.first().map(|b| b.id),
            text: "Line one of multi-line markdown\n\n- [x] Verified wrapped room message\n- Second bullet line".to_owned(),
            ts: chrono::Utc::now(),
        });
    }
    state.modal = Modal::Rooms {
        selected: 0,
        input: String::new(),
        mode: RoomsModalMode::Chat,
    };
    let rooms_view = render_to_string(110, 32, &state);
    assert!(rooms_view.contains("Line one of multi-line markdown"));
    assert!(rooms_view.contains("Verified wrapped room message"));
    assert!(rooms_view.contains("Second bullet line"));
    assert!(rooms_view.contains("d delete"));

    // Kanban 5-column overflow shows `+N more` indicator when a column has many tasks.
    let now = chrono::Utc::now();
    for i in 0..8 {
        state.kanban_tasks.push(KanbanTask {
            id: Uuid::new_v4(),
            board: state.kanban_board.clone(),
            title: format!("Overflow Todo Task {i}"),
            body: String::new(),
            status: KanbanStatus::Todo,
            assignee_bot_id: None,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            worktree_path: None,
            session_id: None,
            pr_url: None,
            goal_mode: false,
            quality_gate_cmd: None,
            parent_ids: Vec::new(),
            artifacts: Vec::new(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            ship: Default::default(),
            created_at: now,
            updated_at: now,
        });
    }
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let kanban_view = render_to_string(130, 22, &state);
    assert!(
        kanban_view.contains("more"),
        "5-column Kanban must show +N more overflow indicator:\n{kanban_view}"
    );
    assert!(!state.last_kanban_filter_hits.borrow().is_empty());
    assert!(!state.last_kanban_card_hits.borrow().is_empty());

    // Slash command popup uses active bot's real engine tag (not hardcoded `claude`).
    state.modal = Modal::None;
    if let Some(bot) = state.bots.get_mut(state.selected_bot_idx) {
        bot.engine = hespa_proto::EngineKind::Codex;
    }
    state.composer_set("/comp");
    let slash_view = render_to_string(110, 30, &state);
    assert!(
        slash_view.contains("codex"),
        "slash popup must show active bot's engine tag:\n{slash_view}"
    );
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
fn model_picker_renders_antigravity_native_models_not_claude_aliases() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.bots[0].engine = hespa_proto::EngineKind::Antigravity;
    state.bots[0].model = Some("gemini-4-neon-high".to_owned());

    assert!(state.open_model_picker());
    let out = render_to_string(120, 34, &state);
    assert!(out.contains("Switch Model · Antigravity CLI"));
    assert!(out.contains("Gemini 4 Neon (High)"));
    assert!(out.contains("gemini-4-neon-high"));
    assert!(out.contains("Gemini 3 Flash"));
    assert!(!out.contains("   sonnet"));
    assert!(!out.contains("   haiku"));
    assert_clean_macos_ui(&out);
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
fn renders_custom_board_kanban_tasks_and_empty_five_column_frame() {
    use crate::app::KanbanModalMode;
    use hespa_proto::{KanbanStatus, KanbanTask, KanbanWorkspaceMode};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let now = chrono::Utc::now();
    state.kanban_tasks = vec![KanbanTask {
        id: Uuid::new_v4(),
        board: "project-x".to_owned(),
        title: "Ship custom board feature".to_owned(),
        body: String::new(),
        status: KanbanStatus::Todo,
        assignee_bot_id: None,
        reviewer_bot_id: None,
        workspace_mode: KanbanWorkspaceMode::BotCwd,
        worktree_path: None,
        session_id: None,
        pr_url: None,
        goal_mode: false,
        quality_gate_cmd: None,
        parent_ids: Vec::new(),
        artifacts: Vec::new(),
        retries: 0,
        max_retries: 3,
        last_error: None,
        ship: Default::default(),
        created_at: now,
        updated_at: now,
    }];
    state.kanban_open_count = 1;
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };

    // Custom non-default board task renders immediately on open with board tag & `all boards` breadcrumb.
    let custom_out = render_to_string(136, 30, &state);
    assert!(custom_out.contains("all boards · 1 open"));
    assert!(custom_out.contains("Ship custom"));
    assert!(custom_out.contains("[project-x]"));

    // Empty Kanban board still renders the full 5-column architectural frame (`TODO 0` .. `DONE 0`).
    state.kanban_tasks.clear();
    state.kanban_open_count = 0;
    let empty_out = render_to_string(136, 30, &state);
    assert!(empty_out.contains("all boards · 0 open"));
    assert!(empty_out.contains("TODO  0"));
    assert!(empty_out.contains("READY  0"));
    assert!(empty_out.contains("RUNNING  0"));
    assert!(empty_out.contains("REVIEW  0"));
    assert!(empty_out.contains("DONE  0"));
    assert!(empty_out.contains("No Kanban tasks yet"));
}

#[test]
fn kanban_detail_wraps_full_comments_scrolls_shows_blocked_header_and_reply_prompt() {
    use crate::app::{KanbanDetailInputMode, KanbanModalMode};
    use hespa_proto::{KanbanComment, KanbanStatus, KanbanTask, KanbanWorkspaceMode};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let now = Utc::now();
    let blocked_id = Uuid::new_v4();
    let review_id = Uuid::new_v4();
    state.kanban_tasks = vec![
        KanbanTask {
            id: review_id,
            board: "default".to_owned(),
            title: "Review PR".to_owned(),
            body: String::new(),
            status: KanbanStatus::Review,
            assignee_bot_id: None,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            worktree_path: None,
            session_id: None,
            pr_url: None,
            goal_mode: false,
            quality_gate_cmd: None,
            parent_ids: Vec::new(),
            artifacts: Vec::new(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            ship: Default::default(),
            created_at: now,
            updated_at: now,
        },
        KanbanTask {
            id: blocked_id,
            board: "default".to_owned(),
            title: "Need architectural decision".to_owned(),
            body: "Line 1 of description\nLine 2 of description".to_owned(),
            status: KanbanStatus::Blocked,
            assignee_bot_id: None,
            reviewer_bot_id: None,
            workspace_mode: KanbanWorkspaceMode::BotCwd,
            worktree_path: None,
            session_id: None,
            pr_url: None,
            goal_mode: false,
            quality_gate_cmd: None,
            parent_ids: Vec::new(),
            artifacts: Vec::new(),
            retries: 1,
            max_retries: 3,
            last_error: Some("Choose between Option A and Option B".to_owned()),
            ship: Default::default(),
            created_at: now,
            updated_at: now,
        },
    ];
    state.kanban_comments.insert(
        blocked_id,
        vec![KanbanComment {
            id: 18,
            task_id: blocked_id,
            author: "architect".to_owned(),
            body: "Detailed analysis paragraph one.\nOption A: keep SQLite WAL.\nOption B: shard per board.\nFINAL_MARKER_UNTRUNCATED".to_owned(),
            created_at: now,
        }],
    );

    // 5-column header explicitly shows `REVIEW 1 · BLOCKED 1`.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let board_out = render_to_string(165, 30, &state);
    assert!(board_out.contains("REVIEW 1 · BLOCKED 1"));
    let narrow_board_out = render_to_string(120, 30, &state);
    assert!(narrow_board_out.contains("REV 1 · BLK 1") || narrow_board_out.contains("REV 1·BLK 1"));

    // Detail renders warm "Needs decision / Blocked:", full untruncated comment, and `r reply & resume`.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 1,
        mode: KanbanModalMode::Detail {
            task_id: blocked_id,
            comment_input: String::new(),
            input_mode: KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    let detail_out = render_to_string(132, 34, &state);
    assert!(detail_out.contains("Needs decision / Blocked:"));
    assert!(!detail_out.contains("Error: Choose between"));
    assert!(detail_out.contains("FINAL_MARKER_UNTRUNCATED"));
    assert!(detail_out.contains("r reply & resume"));

    // ReplyAndResume prompt displays clearly inside a bordered textbox.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 1,
        mode: KanbanModalMode::Detail {
            task_id: blocked_id,
            comment_input: "Go with Option A".to_owned(),
            input_mode: KanbanDetailInputMode::ReplyAndResume,
            scroll: 0,
        },
    };
    let reply_out = render_to_string(132, 34, &state);
    assert!(reply_out.contains("Reply & Resume (wakes bot immediately)"));
    assert!(reply_out.contains("Go with Option A▏"));
    assert_clean_macos_ui(&reply_out);
}

#[test]
fn kanban_detail_reply_and_comment_multiline_box_wraps_dynamically_and_scrolls_tail() {
    use crate::app::{KanbanDetailInputMode, KanbanModalMode};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.sidebar_visible = false;
    let task_id = state.kanban_tasks[0].id;

    let render_rows = |w: u16, h: u16, s: &AppState| -> Vec<String> {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, s)).unwrap();
        let buf = terminal.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect()
    };

    // 1. Short 1-line reply renders a 3-row rounded box (top border + 1 text row + bottom border).
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id,
            comment_input: "Ship Option A".to_owned(),
            input_mode: KanbanDetailInputMode::ReplyAndResume,
            scroll: 0,
        },
    };
    let short_rows = render_rows(72, 26, &state);
    let short_top = short_rows
        .iter()
        .position(|r| r.contains("╭") && r.contains("Reply & Resume (wakes bot immediately)"))
        .expect("rounded top border with Reply & Resume header");
    let short_bottom = short_rows[short_top + 1..]
        .iter()
        .position(|r| r.contains("╰") && r.contains("╯"))
        .map(|off| short_top + 1 + off)
        .expect("rounded bottom border");
    assert_eq!(
        short_bottom - short_top + 1,
        3,
        "1-line reply should size textbox to 3 rows (borders + 1 text line)"
    );
    assert!(short_rows[short_top + 1].contains("Ship Option A▏"));

    // 2. Very long multi-line + word-wrapped reply caps at 6 visible text lines (8 rows with borders),
    //    auto-scrolls to the tail so the latest typed text + cursor are ALWAYS visible, and never clips right.
    let long_reply = format!(
        "HEAD_MARKER_01 {}\nSecond paragraph with extra decision rationale and verification notes.\nThird line ending with TAIL_DECISION_MARKER_99",
        (1..=10)
            .map(|i| format!("decision-clause-{i:02}-alpha-beta"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id,
            comment_input: long_reply,
            input_mode: KanbanDetailInputMode::ReplyAndResume,
            scroll: 0,
        },
    };
    let long_rows = render_rows(72, 28, &state);
    let long_top = long_rows
        .iter()
        .position(|r| r.contains("╭") && r.contains("Reply & Resume (wakes bot immediately)"))
        .expect("rounded top border for long reply");
    let long_bottom = long_rows[long_top + 1..]
        .iter()
        .position(|r| r.contains("╰") && r.contains("╯"))
        .map(|off| long_top + 1 + off)
        .expect("rounded bottom border for long reply");
    assert_eq!(
        long_bottom - long_top + 1,
        8,
        "long wrapped reply should cap textbox height at 8 rows (6 text lines + borders)"
    );
    assert!(
        long_rows[long_top].contains("↑"),
        "overflowing reply textbox should display upward scroll indicator on top border:\n{}",
        long_rows[long_top]
    );
    let visible_box_body = long_rows[long_top + 1..long_bottom].join("\n");
    assert!(
        visible_box_body.contains("TAIL_DECISION_MARKER_99▏"),
        "tail and cursor must remain visible at the bottom of the scrolled textbox:\n{visible_box_body}"
    );
    assert!(
        !visible_box_body.contains("HEAD_MARKER_01"),
        "earliest wrapped line should scroll above the 6-line viewport:\n{visible_box_body}"
    );
    // Every interior row of the bordered box keeps both left and right vertical border glyphs intact.
    for row in &long_rows[long_top + 1..long_bottom] {
        assert!(
            row.contains('│'),
            "interior textbox row missing vertical border: {row}"
        );
    }
    assert_clean_macos_ui(&long_rows.join("\n"));

    // 3. Long unspaced token (no spaces) still wraps cleanly onto multiple lines with tail visible.
    let unspaced = format!("{}UNSPACED_TAIL_77", "X".repeat(140));
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id,
            comment_input: unspaced,
            input_mode: KanbanDetailInputMode::ReplyAndResume,
            scroll: 0,
        },
    };
    let unspaced_rows = render_rows(72, 26, &state);
    let u_top = unspaced_rows
        .iter()
        .position(|r| r.contains("╭") && r.contains("Reply & Resume (wakes bot immediately)"))
        .expect("top border for unspaced reply");
    let u_bottom = unspaced_rows[u_top + 1..]
        .iter()
        .position(|r| r.contains("╰") && r.contains("╯"))
        .map(|off| u_top + 1 + off)
        .expect("bottom border for unspaced reply");
    assert!(
        u_bottom - u_top + 1 >= 5,
        "156-char unspaced reply must wrap across at least 3 rows inside a 72-col terminal"
    );
    let u_body = unspaced_rows[u_top + 1..u_bottom].join("\n");
    assert!(
        u_body.contains("UNSPACED_TAIL_77▏"),
        "tail of long unspaced word must wrap inside the box instead of clipping right:\n{u_body}"
    );

    // 4. Comment mode renders bordered `Add Comment` multi-line textbox as well.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id,
            comment_input: "Line one comment\nLine two comment\nLine three comment".to_owned(),
            input_mode: KanbanDetailInputMode::Comment,
            scroll: 0,
        },
    };
    let comment_rows = render_rows(72, 26, &state);
    let c_top = comment_rows
        .iter()
        .position(|r| r.contains("╭") && r.contains("Add Comment"))
        .expect("rounded top border with Add Comment header");
    let c_bottom = comment_rows[c_top + 1..]
        .iter()
        .position(|r| r.contains("╰") && r.contains("╯"))
        .map(|off| c_top + 1 + off)
        .expect("rounded bottom border for Comment");
    assert_eq!(
        c_bottom - c_top + 1,
        5,
        "3-line comment should size textbox to 5 rows (3 text lines + borders)"
    );
    let c_body = comment_rows[c_top + 1..c_bottom].join("\n");
    assert!(c_body.contains("Line one comment"));
    assert!(c_body.contains("Line two comment"));
    assert!(c_body.contains("Line three comment▏"));
    assert_clean_macos_ui(&comment_rows.join("\n"));
}

#[test]
fn idle_session_unmatched_tool_call_renders_interrupted_instead_of_spinner() {
    use hespa_proto::SessionStatus;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let now = Utc::now();
    state.events_by_session.insert(
        sid,
        vec![SessionEvent {
            seq: 1,
            session_id: sid,
            ts: now,
            payload: EventPayload::ToolCall {
                tool_use_id: "t_crashed".to_owned(),
                tool_name: "Bash".to_owned(),
                input: json!({"command": "long_running_cmd"}),
            },
        }],
    );

    // Mark session Idle: historical unmatched tool call must render muted `⊘`, NOT spinner `⠋`.
    for sessions in state.sessions_by_bot.values_mut() {
        for s in sessions {
            if s.id == sid {
                s.status = SessionStatus::Idle;
            }
        }
    }
    let idle_out = render_to_string(110, 30, &state);
    assert!(idle_out.contains("⊘ Bash · long_running_cmd"));
    assert!(!idle_out.contains("⠋ Bash · long_running_cmd"));

    // Mark session Running: live unmatched tool call renders spinner `⠋`.
    for sessions in state.sessions_by_bot.values_mut() {
        for s in sessions {
            if s.id == sid {
                s.status = SessionStatus::Running;
            }
        }
    }
    let running_out = render_to_string(110, 30, &state);
    assert!(running_out.contains("⠋ Bash · long_running_cmd"));
}

#[test]
fn sidebar_groups_kanban_and_archive_strips_prefix_and_shows_contextual_footer() {
    use hespa_proto::{Session, SessionKind, SessionStatus};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let bot_id = state.bots[0].id;
    let now = Utc::now();

    let sessions = state.sessions_by_bot.entry(bot_id).or_default();
    if let Some(t) = sessions.iter_mut().find(|s| s.kind == SessionKind::Thread) {
        t.pinned = true;
    }
    sessions.push(Session {
        context: None,
        id: Uuid::new_v4(),
        bot_id,
        kind: SessionKind::Thread,
        engine_session_id: Uuid::new_v4(),
        title: "kanban: Security audit S5".to_owned(),
        status: SessionStatus::Idle,
        parent_id: None,
        worktree_path: None,
        unread_count: 2,
        parked: None,
        pinned: false,
        archived: false,
        last_seq: 0,
        created_at: now,
        updated_at: now,
    });
    sessions.push(Session {
        context: None,
        id: Uuid::new_v4(),
        bot_id,
        kind: SessionKind::Thread,
        engine_session_id: Uuid::new_v4(),
        title: "kanban: Old finished task".to_owned(),
        status: SessionStatus::Done,
        parent_id: None,
        worktree_path: None,
        unread_count: 0,
        parked: None,
        pinned: false,
        archived: true,
        last_seq: 0,
        created_at: now,
        updated_at: now,
    });

    // Collapsed by default: shows `▸ Kanban (1) 2`, `▸ Archive (1)`, and `★ ` on pinned thread.
    state.focus = Focus::Sidebar;
    let collapsed = render_to_string(120, 32, &state);
    assert!(collapsed.contains("▸ Kanban (1) 2"));
    assert!(collapsed.contains("▸ Archive (1)"));
    assert!(collapsed.contains("★ "));
    assert!(!collapsed.contains("Security audit"));
    // Contextual 1-line sidebar hints appear in footer when sidebar is focused.
    assert!(collapsed.contains("p pin"));
    assert!(collapsed.contains("a archive"));
    assert!(collapsed.contains("r rename"));

    // Expanding Kanban strips the redundant `kanban: ` prefix so the real task title is readable!
    state.expanded_kanban_groups.insert(bot_id);
    let expanded = render_to_string(120, 32, &state);
    assert!(expanded.contains("▾ Kanban (1) 2"));
    assert!(expanded.contains("▪ Security audit"));
    assert!(!expanded.contains("kanban: Security"));
}

#[test]
fn composer_status_strip_renders_queue_and_steer_pills_with_running_indicator() {
    use hespa_proto::{InboxMode, SessionStatus};

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();

    // Default InboxMode::Queue renders the 4th `queue` pill cleanly.
    let queue_out = render_to_string(120, 32, &state);
    assert!(queue_out.contains(" queue "));
    let [(_, m_e), (_, e_e), (_, p_e), (i_s, i_e)] = state.last_status_pill_bounds.get();
    assert!(m_e < e_e && e_e < p_e && p_e < i_s && i_s < i_e);
    assert_clean_macos_ui(&queue_out);

    // Switching to InboxMode::Steer renders the highlighted `steer` pill.
    state.inbox_mode = InboxMode::Steer;
    let steer_out = render_to_string(120, 32, &state);
    assert!(steer_out.contains(" steer "));
    assert!(!steer_out.contains(" queue "));
    assert_clean_macos_ui(&steer_out);

    // Active Running session keeps both the `steer` pill and `Esc stop` aligned on wide & narrow widths.
    for sessions in state.sessions_by_bot.values_mut() {
        for s in sessions {
            if s.id == sid {
                s.status = SessionStatus::Running;
            }
        }
    }
    let running_wide = render_to_string(120, 32, &state);
    assert!(running_wide.contains(" steer "));
    assert!(running_wide.contains("running"));
    assert!(running_wide.contains("Esc stop"));
    assert_clean_macos_ui(&running_wide);

    let running_narrow = render_to_string(74, 32, &state);
    assert!(running_narrow.contains(" steer "));
    assert!(running_narrow.contains("Esc"));
    assert_clean_macos_ui(&running_narrow);
}

fn render_rows(width: u16, height: u16, state: &AppState) -> Vec<String> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw(f, state)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
        })
        .collect()
}

fn select_demo_session(state: &mut AppState, title: &str) {
    let sid = state
        .sessions_by_bot
        .values()
        .flatten()
        .find(|s| s.title == title)
        .map(|s| s.id)
        .unwrap();
    state.selected_session_id = Some(sid);
}

fn task_ev(seq: i64, session_id: Uuid, payload: EventPayload) -> SessionEvent {
    SessionEvent {
        seq,
        session_id,
        ts: Utc::now(),
        payload,
    }
}

fn sub(parent: &str, event: EventPayload) -> EventPayload {
    EventPayload::SubagentActivity {
        parent_tool_use_id: parent.to_owned(),
        event: Box::new(event),
    }
}

/// A completed foreground Explore subagent with three nested steps.
fn subagent_transcript(sid: Uuid) -> Vec<SessionEvent> {
    vec![
        task_ev(
            1,
            sid,
            EventPayload::ToolCall {
                tool_use_id: "toolu_agent".to_owned(),
                tool_name: "Agent".to_owned(),
                input: json!({"description": "Find config loader", "subagent_type": "Explore", "prompt": "Locate the config loader."}),
            },
        ),
        task_ev(
            2,
            sid,
            EventPayload::TaskStarted {
                task_id: "task_a".to_owned(),
                tool_use_id: Some("toolu_agent".to_owned()),
                task_type: "local_agent".to_owned(),
                description: "Find config loader".to_owned(),
                subagent_type: Some("Explore".to_owned()),
                is_backgrounded: false,
            },
        ),
        task_ev(
            3,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolCall {
                    tool_use_id: "toolu_sub_1".to_owned(),
                    tool_name: "Grep".to_owned(),
                    input: json!({"pattern": "load_config"}),
                },
            ),
        ),
        task_ev(
            4,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolResult {
                    tool_use_id: "toolu_sub_1".to_owned(),
                    content: "src/config.rs:12".to_owned(),
                    is_error: false,
                },
            ),
        ),
        task_ev(
            5,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolCall {
                    tool_use_id: "toolu_sub_2".to_owned(),
                    tool_name: "Read".to_owned(),
                    input: json!({"file_path": "src/config.rs"}),
                },
            ),
        ),
        task_ev(
            6,
            sid,
            sub(
                "toolu_agent",
                EventPayload::ToolResult {
                    tool_use_id: "toolu_sub_2".to_owned(),
                    content: "fn load_config() {}".to_owned(),
                    is_error: false,
                },
            ),
        ),
        task_ev(
            7,
            sid,
            sub(
                "toolu_agent",
                EventPayload::AssistantText {
                    text: "The loader lives in src/config.rs.".to_owned(),
                    thinking_duration_ms: None,
                },
            ),
        ),
        task_ev(
            8,
            sid,
            EventPayload::TaskFinished {
                task_id: "task_a".to_owned(),
                tool_use_id: Some("toolu_agent".to_owned()),
                status: "completed".to_owned(),
                summary: "Found it.".to_owned(),
                output_file: None,
                usage: hespa_proto::TaskUsage {
                    total_tokens: Some(11_065),
                    tool_uses: Some(2),
                    duration_ms: Some(3_996),
                },
            },
        ),
        task_ev(
            9,
            sid,
            EventPayload::ToolResult {
                tool_use_id: "toolu_agent".to_owned(),
                content: "Config loader: src/config.rs".to_owned(),
                is_error: false,
            },
        ),
    ]
}

#[test]
fn subagent_card_nests_steps_collapsed_by_default_and_expands_on_toggle() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state
        .events_by_session
        .insert(sid, subagent_transcript(sid));

    let collapsed = render_rows(124, 40, &state).join("\n");
    assert!(collapsed.contains("▸ ✓ Agent · Explore · Find config loader"));
    assert!(collapsed.contains("3 steps · 4.0s · 11.1k tokens"));
    // Collapsed: only the last step, with a closing tree guide.
    assert!(collapsed.contains("│   └ ◆ The loader lives in src/config.rs."));
    assert!(!collapsed.contains("Grep · load_config"));
    // Agent task lifecycle is shown inside the card, never as extra lines.
    assert!(!collapsed.contains("Subagent started"));
    assert!(!collapsed.contains("Subagent finished"));

    state.toggle_tool_card("toolu_agent");
    let expanded = render_rows(124, 40, &state).join("\n");
    assert!(expanded.contains("▾ ✓ Agent · Explore · Find config loader"));
    assert!(expanded.contains("▎ Locate the config loader."));
    assert!(expanded.contains("│   ├ ✓ Grep · load_config"));
    assert!(expanded.contains("│   ├ ✓ Read · src/config.rs"));
    assert!(expanded.contains("│   ├ ◆ The loader lives in src/config.rs."));
    assert!(expanded.contains("│   └ Result"));
    assert!(expanded.contains("Config loader: src/config.rs"));
    // Nested steps never leak out as top-level tool cards.
    assert!(!expanded.contains("    │ ▸ ✓ Grep"));
    assert_clean_macos_ui(&expanded);
}

#[test]
fn subagent_steps_render_after_history_replay() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.remove(&sid);
    state.apply_server_frame(hespa_proto::ServerFrame::Replay {
        session_id: sid,
        events: subagent_transcript(sid),
        pending_permissions: Vec::new(),
    });
    state.toggle_tool_card("toolu_agent");
    let rendered = render_rows(124, 40, &state).join("\n");
    assert!(rendered.contains("▾ ✓ Agent · Explore · Find config loader"));
    assert!(rendered.contains("├ ✓ Grep · load_config"));
}

#[test]
fn background_task_lines_render_muted_and_failures_in_danger() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let started = |seq, id: &str, desc: &str| {
        task_ev(
            seq,
            sid,
            EventPayload::TaskStarted {
                task_id: id.to_owned(),
                tool_use_id: None,
                task_type: "local_bash".to_owned(),
                description: desc.to_owned(),
                subagent_type: None,
                is_backgrounded: true,
            },
        )
    };
    let finished = |seq, id: &str, status: &str, summary: &str, ms| {
        task_ev(
            seq,
            sid,
            EventPayload::TaskFinished {
                task_id: id.to_owned(),
                tool_use_id: None,
                status: status.to_owned(),
                summary: summary.to_owned(),
                output_file: None,
                usage: hespa_proto::TaskUsage {
                    total_tokens: None,
                    tool_uses: None,
                    duration_ms: Some(ms),
                },
            },
        )
    };
    state.events_by_session.insert(
        sid,
        vec![
            started(1, "b1", "Run e2e suite"),
            started(2, "b2", "Lint docs"),
            started(3, "m1", "Watch build log"),
            finished(4, "b1", "completed", "e2e passed (exit code 0)", 6_017),
            finished(5, "b2", "failed", "lint failed (exit code 1)", 1_200),
            task_ev(
                6,
                sid,
                EventPayload::TaskStarted {
                    task_id: "x1".to_owned(),
                    tool_use_id: None,
                    task_type: "remote_agent".to_owned(),
                    description: "Cloud review".to_owned(),
                    subagent_type: None,
                    is_backgrounded: true,
                },
            ),
        ],
    );

    let rows = render_rows(124, 40, &state);
    let joined = rows.join("\n");
    assert!(joined.contains("⏵ Background task started · Run e2e suite"));
    assert!(joined.contains("✓ Background task finished · e2e passed (exit code 0) · 6.0s"));
    assert!(joined.contains("✕ Background task failed · lint failed (exit code 1) · 1.2s"));
    // Unknown task types are shown verbatim.
    assert!(joined.contains("⏵ Task (remote_agent) started · Cloud review"));

    let backend = TestBackend::new(124, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let (row_idx, col) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            r.find("Background task failed")
                .map(|byte| (y, r[..byte].chars().count()))
        })
        .unwrap();
    let fg = buffer[(u16::try_from(col).unwrap(), u16::try_from(row_idx).unwrap())].fg;
    assert_eq!(fg, state.theme.danger);
    let (ok_row, ok_col) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            r.find("Background task finished")
                .map(|byte| (y, r[..byte].chars().count()))
        })
        .unwrap();
    let ok_fg = buffer[(
        u16::try_from(ok_col).unwrap(),
        u16::try_from(ok_row).unwrap(),
    )]
        .fg;
    assert_eq!(ok_fg, state.theme.text_muted);
}

#[test]
fn live_background_snapshot_drives_status_indicator_sidebar_marker_and_agent_spinner() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let mut events = subagent_transcript(sid);
    // Turn the agent into a backgrounded one that is still running.
    events.truncate(7);
    if let EventPayload::TaskStarted {
        is_backgrounded, ..
    } = &mut events[1].payload
    {
        *is_backgrounded = true;
    }
    state.events_by_session.insert(sid, events);
    state.apply_server_frame(hespa_proto::ServerFrame::Event {
        event: task_ev(
            0,
            sid,
            EventPayload::BackgroundTasksChanged {
                active_count: 2,
                tasks: vec![
                    hespa_proto::BackgroundTaskInfo {
                        task_id: "task_a".to_owned(),
                        task_type: "local_agent".to_owned(),
                        description: "Find config loader".to_owned(),
                        subagent_type: Some("Explore".to_owned()),
                        start_time_ms: None,
                    },
                    hespa_proto::BackgroundTaskInfo {
                        task_id: "b1".to_owned(),
                        task_type: "local_bash".to_owned(),
                        description: "Run e2e suite".to_owned(),
                        subagent_type: None,
                        start_time_ms: None,
                    },
                ],
            },
        ),
    });

    let rendered = render_rows(124, 40, &state).join("\n");
    assert!(rendered.contains("⏵ 1 subagent · 1 background"));
    assert!(rendered.contains("Main ◆ ⏵2"));
    assert!(rendered.contains("⠋ Agent · Explore · Find config loader"));
    assert!(rendered.contains("background · 3 steps"));
}

#[test]
fn tasks_modal_lists_running_and_recently_finished_tasks() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.motion.intro = None;
    select_demo_session(&mut state, "ws-auth-audit");
    state.open_tasks_modal();
    assert_eq!(state.modal, Modal::Tasks { selected: 0 });

    let rendered = render_rows(130, 40, &state).join("\n");
    assert!(rendered.contains("Background Tasks"));
    assert!(rendered.contains("RUNNING  1 subagent · 1 background"));
    assert!(rendered.contains("general-purpose"));
    assert!(rendered.contains("last: Grep · 5.8k tokens"));
    assert!(rendered.contains("Watch e2e log for failures"));
    assert!(rendered.contains("RECENTLY FINISHED"));
    assert!(rendered.contains("Lint documentation  failed · 1.2s"));
    assert!(rendered.contains("completed · 4.1s · 11.2k tokens"));
    assert_clean_macos_ui(&rendered);
}

#[test]
fn demo_thread_showcases_subagents_and_background_tasks() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.motion.intro = None;
    select_demo_session(&mut state, "ws-auth-audit");
    let rendered = render_rows(130, 50, &state).join("\n");
    assert!(rendered.contains("✓ Agent · Explore · Audit WebSocket auth checks"));
    assert!(rendered.contains("Agent · general-purpose · Draft auth hardening notes"));
    assert!(rendered.contains("⏵ Background task started · Run daemon e2e suite"));
    assert!(rendered.contains("✕ Background task failed"));
    assert!(rendered.contains("ws-auth-audit ⏸ ⏵2"));
    assert!(rendered.contains("⏵ 1 subagent · 1 background"));
    // Autopilot: the parked demo run shows its rate-limit wait in the dock.
    assert!(rendered.contains("WAITING"));
    assert!(rendered.contains("Waiting for rate limit reset at"));
    assert!(rendered.contains("five_hour usage limit reached"));
}

#[test]
fn lost_tasks_render_as_muted_warning_and_unlisted_background_agents_as_unknown() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.remove(&sid);
    let mut events = subagent_transcript(sid);
    // Backgrounded agent without `TaskFinished`, plus a lost background shell task.
    events.truncate(7);
    if let EventPayload::TaskStarted {
        is_backgrounded, ..
    } = &mut events[1].payload
    {
        *is_backgrounded = true;
    }
    events.push(task_ev(
        20,
        sid,
        EventPayload::TaskStarted {
            task_id: "b_lost".to_owned(),
            tool_use_id: None,
            task_type: "local_bash".to_owned(),
            description: "Watch dev server".to_owned(),
            subagent_type: None,
            is_backgrounded: true,
        },
    ));
    events.push(task_ev(
        21,
        sid,
        EventPayload::TaskFinished {
            task_id: "b_lost".to_owned(),
            tool_use_id: None,
            status: "lost".to_owned(),
            summary: "Engine process ended before the task finished".to_owned(),
            output_file: None,
            usage: hespa_proto::TaskUsage::default(),
        },
    ));
    state.apply_server_frame(hespa_proto::ServerFrame::Replay {
        session_id: sid,
        events,
        pending_permissions: Vec::new(),
    });
    // Daemon sends an empty snapshot after the replay: the agent is not running.
    state.apply_server_frame(hespa_proto::ServerFrame::Event {
        event: task_ev(
            0,
            sid,
            EventPayload::BackgroundTasksChanged {
                active_count: 0,
                tasks: Vec::new(),
            },
        ),
    });

    let rows = render_rows(124, 40, &state);
    let joined = rows.join("\n");
    assert!(joined.contains("◌ Agent · Explore · Find config loader  status unknown · background"));
    assert!(!joined.contains("⠋ Agent"));
    assert!(!joined.contains("⏵ 1 subagent"));
    assert!(
        joined.contains("△ Background task lost · Engine process ended before the task finished")
    );

    let backend = TestBackend::new(124, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw(f, &state)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let (row, col) = rows
        .iter()
        .enumerate()
        .find_map(|(y, r)| {
            r.find("Background task lost")
                .map(|byte| (y, r[..byte].chars().count()))
        })
        .unwrap();
    let fg = buffer[(u16::try_from(col).unwrap(), u16::try_from(row).unwrap())].fg;
    assert_eq!(fg, state.theme.warning);
    assert_ne!(fg, state.theme.danger);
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
fn demo_renders_context_meter_compaction_marker_and_fail_open_hook() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    // Header context meter of the active session (29.5k of 200k): token counts and a
    // mini gauge on wide terminals, the percentage alone on narrower ones.
    let wide = render_to_string(200, 50, &state);
    assert!(wide.contains("ctx 15% 29k/200k"), "missing context meter");
    // Durable compaction marker in the timeline.
    assert!(wide.contains("Context compacted (auto, 168k → 12k tokens)"));
    let narrow = render_to_string(140, 50, &state);
    assert!(narrow.contains("ctx 15%"));
    assert!(!narrow.contains("29k/200k"));

    state.modal = Modal::Hooks {
        selected: 0,
        mode: crate::app::HooksModalMode::Browse,
    };
    let hooks = render_to_string(140, 40, &state);
    assert!(hooks.contains("fail-open"));

    state.modal = Modal::Hooks {
        selected: 0,
        mode: crate::app::HooksModalMode::Create {
            name: "guard".to_owned(),
            is_webhook: false,
            command_or_url: "./guard.sh".to_owned(),
            secret_env: String::new(),
            events: vec![hespa_proto::HookEvent::ToolPre],
            event_cursor: 0,
            field: 3,
            fail_open: false,
        },
    };
    let create = render_to_string(140, 40, &state);
    assert!(create.contains("On hook error"));
    assert!(create.contains("deny the tool call (default)"));
    if let Modal::Hooks {
        mode: crate::app::HooksModalMode::Create { fail_open, .. },
        ..
    } = &mut state.modal
    {
        *fail_open = true;
    }
    assert!(render_to_string(140, 40, &state).contains("continue the tool call (fail-open)"));
}

fn checklist(items: &[(&str, hespa_proto::TaskListStatus)]) -> EventPayload {
    EventPayload::TaskListUpdated {
        items: items
            .iter()
            .map(|(content, status)| hespa_proto::TaskListItem {
                content: (*content).to_owned(),
                status: *status,
                active_form: None,
            })
            .collect(),
    }
}

#[test]
fn task_checklist_renders_once_per_turn_with_latest_state() {
    use hespa_proto::TaskListStatus::{Completed, InProgress, Pending};
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let user = |seq: i64, text: &str| {
        task_ev(
            seq,
            sid,
            EventPayload::UserMessage {
                steered: false,
                delivery_id: Uuid::new_v4(),
                text: text.to_owned(),
                attachments: Vec::new(),
            },
        )
    };
    state.events_by_session.insert(
        sid,
        vec![
            user(1, "Plan the release"),
            task_ev(
                2,
                sid,
                checklist(&[("Bump version", InProgress), ("Tag", Pending)]),
            ),
            task_ev(
                3,
                sid,
                checklist(&[("Bump version", Completed), ("Tag", InProgress)]),
            ),
            // Cleared on completion: the turn keeps showing its last non-empty list.
            task_ev(4, sid, checklist(&[])),
        ],
    );
    let rendered = render_rows(110, 40, &state).join("\n");
    assert_eq!(rendered.matches("Tasks · 1/2").count(), 1, "{rendered}");
    assert!(rendered.contains("✓ Bump version"));
    assert!(rendered.contains("▸ Tag"));
    assert!(!rendered.contains("○ Tag"));
    assert_clean_macos_ui(&rendered);
}

#[test]
fn tool_image_renders_open_row_targeting_the_stored_file() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let file = hespa_proto::DeliverableFile {
        id: "img-1".to_owned(),
        path: "/tmp/hespa/tool-images/shot.png".to_owned(),
        filename: "image-1a2b3c4d.png".to_owned(),
        kind: hespa_proto::DeliverableKind::Image,
        mime_type: "image/png".to_owned(),
        size_bytes: 1024,
    };
    let image = |tool_use_id: &str| EventPayload::ToolImage {
        tool_use_id: tool_use_id.to_owned(),
        media_type: "image/png".to_owned(),
        width: Some(640),
        height: Some(480),
        size_bytes: 1024,
        file: Some(file.clone()),
        data_base64: None,
    };
    state.events_by_session.insert(
        sid,
        vec![
            task_ev(
                1,
                sid,
                EventPayload::ToolCall {
                    tool_use_id: "toolu_shot".to_owned(),
                    tool_name: "mcp__browser__screenshot".to_owned(),
                    input: serde_json::json!({}),
                },
            ),
            task_ev(
                2,
                sid,
                EventPayload::ToolResult {
                    tool_use_id: "toolu_shot".to_owned(),
                    content: String::new(),
                    is_error: false,
                },
            ),
            task_ev(3, sid, image("toolu_shot")),
        ],
    );
    let rendered = render_rows(110, 30, &state).join("\n");
    assert!(
        rendered.contains("[image: image-1a2b3c4d.png 640x480]  open"),
        "{rendered}"
    );
    let entries = super::chat::build_chat_entries(&state);
    assert!(entries.iter().any(|(_, hit)| matches!(
        hit,
        Some(crate::app::ChatRowTarget::Deliverable(path)) if path == "/tmp/hespa/tool-images/shot.png"
    )));
    assert_clean_macos_ui(&rendered);
}

#[test]
fn demo_thread_showcases_checklist_and_tool_image() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.motion.intro = None;
    select_demo_session(&mut state, "ws-auth-audit");
    let rendered = render_rows(130, 80, &state).join("\n");
    assert!(rendered.contains("Tasks · 2/3"), "{rendered}");
    assert!(rendered.contains("[image: image-1a2b3c4d.png 1280x800]"));
}

#[test]
fn renders_permission_always_label_question_modal_and_plan_review_card() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let sid = state.selected_session_id.unwrap();
    let demo_queue = state.pending_permissions.get(&sid).cloned().unwrap();

    // Permission bar names the always-allow rule the engine offered.
    let perm_out = render_to_string(140, 40, &state);
    assert!(perm_out.contains("Permission · Write"));
    assert!(perm_out.contains("[y] Allow once"));
    assert!(perm_out.contains("[a] Always: auto-accept edits"));
    assert_clean_macos_ui(&perm_out);

    // Question prompt bar + modal.
    if let Some(list) = state.pending_permissions.get_mut(&sid) {
        list.retain(|p| p.tool_name == "AskUserQuestion");
    }
    let bar_out = render_to_string(140, 40, &state);
    assert!(bar_out.contains("Question · Database"));
    assert!(bar_out.contains("Which database should the cache layer use?"));
    assert!(bar_out.contains("(+1 more)"));
    assert!(bar_out.contains("[o] Answer"));
    assert!(bar_out.contains("[n] Decline"));
    assert!(state.open_active_prompt());
    if let Modal::Question(draft) = &mut state.modal {
        draft.activate_option(0);
    }
    let q_out = render_to_string(140, 40, &state);
    assert!(q_out.contains("Question 1 of 2"));
    assert!(q_out.contains("✓ Database"));
    assert!(q_out.contains("Checks"));
    assert!(q_out.contains("Select one"));
    assert!(q_out.contains("(•) SQLite"));
    assert!(q_out.contains("( ) Redis"));
    assert!(q_out.contains("Embedded, zero setup"));
    assert!(q_out.contains("Other…"));
    assert!(q_out.contains("Submit answers"));
    assert_clean_macos_ui(&q_out);
    if let Modal::Question(draft) = &mut state.modal {
        draft.go_to(1);
    }
    let q2_out = render_to_string(140, 40, &state);
    assert!(q2_out.contains("Which checks should run before every commit?"));
    assert!(q2_out.contains("Select all that apply"));
    assert!(q2_out.contains("[ ] cargo clippy"));

    // Plan review bar + card.
    state.modal = Modal::None;
    if let Some(list) = state.pending_permissions.get_mut(&sid) {
        list.clear();
    }
    let plan = demo_queue
        .iter()
        .find(|p| p.tool_name == "ExitPlanMode")
        .cloned()
        .unwrap();
    state.pending_permissions.insert(sid, vec![plan]);
    let plan_bar = render_to_string(140, 40, &state);
    assert!(plan_bar.contains("Plan review"));
    assert!(plan_bar.contains("Add a response cache"));
    assert!(plan_bar.contains("[o] Review"));
    assert!(plan_bar.contains("[n] Keep planning…"));
    assert!(state.open_active_prompt());
    let plan_out = render_to_string(140, 40, &state);
    assert!(plan_out.contains("Add a response cache"));
    assert!(plan_out.contains("TTL map keyed by request hash"));
    assert!(plan_out.contains("Approve & auto-accept edits"));
    assert!(plan_out.contains("Approve, review edits manually"));
    assert!(plan_out.contains("Keep planning…"));
    assert_clean_macos_ui(&plan_out);
    if let Modal::PlanReview(draft) = &mut state.modal {
        draft.feedback = Some("drop step 3".to_owned());
    }
    let fb_out = render_to_string(140, 40, &state);
    assert!(fb_out.contains("Keep planning: tell the engine what to change"));
    assert!(fb_out.contains("drop step 3"));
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

fn demo_task_id(state: &AppState, status: hespa_proto::KanbanStatus) -> Uuid {
    state
        .kanban_tasks
        .iter()
        .find(|t| t.status == status)
        .map(|t| t.id)
        .unwrap()
}

#[test]
fn renders_awaiting_ci_in_review_column_with_ci_tab_and_ship_badges() {
    use crate::app::KanbanModalMode;
    use hespa_proto::KanbanStatus;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let board = render_to_string(170, 34, &state);
    // `CI` filter tab sits between Review and Blocked.
    let review_tab = board.find(" Review ").unwrap();
    let ci_tab = board.find(" CI ").unwrap();
    let blocked_tab = board.find(" Blocked ").unwrap();
    assert!(review_tab < ci_tab && ci_tab < blocked_tab);
    // Review column header counts the awaiting-CI card separately.
    assert!(board.contains("REVIEW 1 · CI 1"), "{board}");
    // The awaiting-CI card carries the compact CI marker instead of the assignee line.
    assert!(board.contains("CI failing #128"));
    assert!(board.contains("1-9 filter"));
    assert!(board.contains("S ship settings"));
    assert!(board.contains("R report"));
    assert_clean_macos_ui(&board);

    // AwaitingCi is ordered right after Review in the `All` list (narrow terminal).
    let order: Vec<KanbanStatus> = state
        .visible_kanban_tasks(None)
        .iter()
        .map(|t| t.status)
        .collect();
    let review_pos = order.iter().position(|s| *s == KanbanStatus::Review);
    let ci_pos = order.iter().position(|s| *s == KanbanStatus::AwaitingCi);
    assert_eq!(ci_pos, review_pos.map(|p| p + 1));
    assert_eq!(
        AppState::kanban_board_col(KanbanStatus::AwaitingCi),
        AppState::kanban_board_col(KanbanStatus::Review)
    );

    // `CI` filter list row shows PR number, failing checks, and rounds.
    state.modal = Modal::Kanban {
        status_filter: Some(KanbanStatus::AwaitingCi),
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let ci_list = render_to_string(170, 30, &state);
    assert!(ci_list.contains("AWAITING CI"));
    assert!(ci_list.contains("PR #128 · CI failing: clippy, test (ubuntu-latest)"));

    // Review list row shows the review round count.
    state.modal = Modal::Kanban {
        status_filter: Some(KanbanStatus::Review),
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let review_list = render_to_string(170, 30, &state);
    assert!(review_list.contains("review rounds 2"));
}

#[test]
fn renders_kanban_detail_ship_state_and_context_ship_actions() {
    use crate::app::{KanbanDetailInputMode, KanbanModalMode};
    use hespa_proto::KanbanStatus;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let ci_id = demo_task_id(&state, KanbanStatus::AwaitingCi);
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id: ci_id,
            comment_input: String::new(),
            input_mode: KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    let detail = render_to_string(180, 34, &state);
    assert!(detail.contains("[Awaiting CI]"));
    assert!(detail.contains("PR #128 → main @ 3f9c2a17"));
    assert!(detail.contains("failing: clippy, test (ubuntu-latest)"));
    assert!(detail.contains("pending: test (macos-latest)"));
    assert!(detail.contains("review rounds 1 · CI-fix rounds 1"));
    assert!(detail.contains("Note: CI-fix turn dispatched for 2 failing checks"));
    assert!(detail.contains("C recheck CI"));
    assert!(detail.contains("m merge"));
    assert!(!detail.contains("y approve"));
    assert!(!detail.contains("p ship PR"));
    assert_clean_macos_ui(&detail);

    let review_id = demo_task_id(&state, KanbanStatus::Review);
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id: review_id,
            comment_input: String::new(),
            input_mode: KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    let review = render_to_string(180, 34, &state);
    assert!(review.contains("y approve  n changes  p ship PR"));
    assert!(!review.contains("C recheck CI"));
    assert!(!review.contains("m merge"));

    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id: review_id,
            comment_input: String::new(),
            input_mode: KanbanDetailInputMode::RequestChanges,
            scroll: 0,
        },
    };
    let changes = render_to_string(180, 34, &state);
    assert!(changes.contains("Request Changes (one finding per line)"));
    assert!(changes.contains("Enter send findings to coder"));
}

#[test]
fn renders_board_settings_form_and_scrollable_epic_report() {
    use crate::app::KanbanModalMode;
    use crate::app::kanban_ship::board_settings_mode;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    let settings = state.kanban_board_settings.get("default").cloned().unwrap();
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: board_settings_mode(&settings),
    };
    let form = render_to_string(140, 30, &state);
    assert!(form.contains("Ship Settings · board `default`"));
    assert!(form.contains("pr (push + pull request)"));
    assert!(form.contains("autopilot"));
    assert!(form.contains("Draft PR"));
    assert!(form.contains("(inherit)"));
    assert!(form.contains("0 = never escalate"));
    assert_clean_macos_ui(&form);

    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::EpicReport {
            board: Some("default".to_owned()),
            scroll: 0,
        },
    };
    let report = render_to_string(140, 30, &state);
    assert!(report.contains("Epic Report · board `default`"));
    assert!(report.contains("NEEDS ATTENTION"));
    assert!(report.contains("Add retry backoff to webhook sender: CI failing"));
    assert!(report.contains("r refresh"));
    assert_clean_macos_ui(&report);

    // Scrolling moves the first markdown line out of view.
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::EpicReport {
            board: Some("default".to_owned()),
            scroll: 3,
        },
    };
    let scrolled = render_to_string(140, 30, &state);
    assert!(!scrolled.contains("Epic report: board `default`"));

    state.kanban_epic_report = None;
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::EpicReport {
            board: None,
            scroll: 0,
        },
    };
    let loading = render_to_string(140, 30, &state);
    assert!(loading.contains("Loading epic report"));
}

#[test]
fn renders_epic_plan_banner_list_reject_form_and_stack_details() {
    use crate::app::KanbanModalMode;
    use hespa_proto::KanbanPlanStatus;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let board = render_to_string(180, 34, &state);
    assert!(board.contains("Plan pending approval · default · 2 tasks"));
    assert!(board.contains("A approve  X reject  P plans"));
    assert!(board.contains("PLANNED  2"));
    assert!(board.contains("planned · @"));
    assert!(board.contains("┆ Design rate-limit"));
    assert_clean_macos_ui(&board);

    // Drafting: no actions, just the status.
    state.kanban_plans[0].status = KanbanPlanStatus::Drafting;
    let drafting = render_to_string(180, 34, &state);
    assert!(drafting.contains("Architect is drafting the plan…"));
    assert!(!drafting.contains("A approve"));
    state.kanban_plans[0].feedback = Some("smaller tasks".to_owned());
    let replanning = render_to_string(180, 34, &state);
    assert!(replanning.contains("re-planning with your feedback"));
    state.kanban_plans[0].status = KanbanPlanStatus::Pending;

    // Filtered list mode groups planned tasks under their own heading.
    state.modal = Modal::Kanban {
        status_filter: Some(hespa_proto::KanbanStatus::Planned),
        selected: 0,
        mode: KanbanModalMode::Browse,
    };
    let planned = render_to_string(140, 34, &state);
    assert!(planned.contains("PLANNED"));
    assert!(planned.contains("Enforce rate limits in the WebSocket gateway"));

    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Plans { selected: 0 },
    };
    let list = render_to_string(160, 30, &state);
    assert!(list.contains("Epic Plans"));
    assert!(list.contains("1 open · 1 total"));
    assert!(list.contains("pending approval"));
    assert!(list.contains("feedback: smaller tasks"));
    assert!(list.contains("a approve   x reject"));
    assert_clean_macos_ui(&list);

    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::RejectPlan {
            board: "default".to_owned(),
            feedback: String::new(),
            back_to_plans: false,
        },
    };
    let reject = render_to_string(160, 30, &state);
    assert!(reject.contains("Reject epic plan · board `default`"));
    assert!(reject.contains("Removes the 2 planned tasks."));
    assert!(reject.contains("Enter discard plan"));

    // Stacked task detail: branch, parent, conflict rounds.
    let stacked = state
        .kanban_tasks
        .iter()
        .find(|t| t.ship.stack_parent.is_some())
        .map(|t| t.id)
        .unwrap();
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id: stacked,
            comment_input: String::new(),
            input_mode: crate::app::KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    let detail = render_to_string(180, 34, &state);
    assert!(detail.contains("Branch: hespa/audit-pagination-8d21"));
    assert!(detail.contains("stacked on Add retry backoff to webhook sender"));
    assert!(detail.contains("Rebase: conflict rounds 1"));

    // Planned task detail explains the gate and offers plan actions.
    let planned_id = state
        .kanban_tasks
        .iter()
        .find(|t| t.status == hespa_proto::KanbanStatus::Planned)
        .map(|t| t.id)
        .unwrap();
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Detail {
            task_id: planned_id,
            comment_input: String::new(),
            input_mode: crate::app::KanbanDetailInputMode::None,
            scroll: 0,
        },
    };
    let planned_detail = render_to_string(180, 34, &state);
    assert!(planned_detail.contains("[Planned]"));
    assert!(planned_detail.contains("waits for epic plan approval"));
    assert!(planned_detail.contains("A approve plan  X reject plan"));
    assert!(!planned_detail.contains("p ship PR"));
}

#[test]
fn renders_plan_epic_auto_approve_and_board_plan_settings() {
    use crate::app::KanbanModalMode;
    use crate::app::kanban_ship::board_settings_mode;

    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::PlanEpic {
            spec: "Overnight".to_owned(),
            coder_idx: 0,
            reviewer_idx: 0,
            ship_idx: 0,
            auto_merge_idx: 0,
            auto_approve_idx: 1,
            field: 5,
        },
    };
    let epic = render_to_string(160, 34, &state);
    assert!(epic.contains("Auto-approve"));
    assert!(epic.contains("waits for your approval"));

    let settings = state.kanban_board_settings.get("default").cloned().unwrap();
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: board_settings_mode(&settings),
    };
    let form = render_to_string(160, 30, &state);
    assert!(form.contains("Auto-approve"));
    assert!(form.contains("Max conflicts"));
    assert!(form.contains("resolver turns per rebase"));
    assert_clean_macos_ui(&form);

    // Editing a planned task shows its status as unchanged instead of `todo`.
    let planned = state
        .kanban_tasks
        .iter()
        .find(|t| t.status == hespa_proto::KanbanStatus::Planned)
        .map(|t| t.id)
        .unwrap();
    state.modal = Modal::Kanban {
        status_filter: None,
        selected: 0,
        mode: KanbanModalMode::Edit {
            task_id: planned,
            title: "x".to_owned(),
            body: String::new(),
            assignee_idx: 0,
            reviewer_idx: 0,
            status_idx: crate::app::kanban_ship::KANBAN_STATUS_CYCLE.len(),
            field: 4,
        },
    };
    let edit = render_to_string(160, 30, &state);
    assert!(edit.contains("planned (unchanged)"));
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
