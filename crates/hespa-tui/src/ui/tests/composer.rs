use super::*;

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
    assert!(!edit_out.contains("Profile"));
    assert_clean_macos_ui(&edit_out);

    // Antigravity bots get the profile selector (demo bot: isolated).
    state.modal = Modal::None;
    state.selected_bot_idx = state
        .bots
        .iter()
        .position(|b| b.engine == hespa_proto::EngineKind::Antigravity)
        .unwrap();
    assert!(state.open_edit_bot_modal());
    if let Modal::EditBot { field, .. } = &mut state.modal {
        *field = 7;
    }
    let agy_out = render_to_string(120, 34, &state);
    assert!(agy_out.contains("Profile"));
    assert!(agy_out.contains("◀ isolated (Hespa profile) ▶"));
    assert!(agy_out.contains("same sign-in"));
    assert_clean_macos_ui(&agy_out);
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
    use super::super::widgets::{render_braille_sparkline, render_mini_gauge};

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
