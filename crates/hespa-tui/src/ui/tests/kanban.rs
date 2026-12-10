use super::*;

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
