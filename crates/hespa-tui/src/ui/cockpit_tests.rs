//! Render tests for the Needs-You and Mission Control views.

use std::path::PathBuf;

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::draw;
use crate::app::{AppState, Modal};
use crate::theme::Theme;

fn render_lines(width: u16, height: u16, state: &AppState) -> Vec<String> {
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

fn demo_state() -> AppState {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/hespa/bots"));
    state.skip_intro();
    state
}

#[test]
fn needs_you_view_groups_items_by_urgency_with_hosts_and_actions() {
    let mut state = demo_state();
    assert!(state.needs_you_count() >= 5, "demo seeds the queue");
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    let lines = render_lines(140, 44, &state);
    let out = lines.join("\n");
    if std::env::var_os("HESPA_PRINT_RENDER").is_some() {
        println!("{out}");
    }
    assert!(out.contains("NEEDS YOU"));
    assert!(out.contains("BLOCKING AN AGENT"));
    assert!(out.contains("NEEDS A DECISION"));
    assert!(out.contains("WHEN YOU HAVE TIME"));
    assert!(
        out.contains("build-box/infra"),
        "remote items carry host/bot"
    );
    assert!(
        out.contains("nas offline"),
        "unreachable hosts are reported"
    );
    assert!(out.contains("Esc close"));
    // The dock entry carries the badge.
    assert!(out.contains(&format!("Needs you {}", state.needs_you_count())));
    // Highest urgency first: the first item row belongs to the blocking section.
    let blocking = lines
        .iter()
        .position(|l| l.contains("BLOCKING AN AGENT"))
        .unwrap();
    let decision = lines
        .iter()
        .position(|l| l.contains("NEEDS A DECISION"))
        .unwrap();
    assert!(blocking < decision);
}

#[test]
fn needs_you_view_shows_the_reply_input() {
    let mut state = demo_state();
    let item = state.needs_you.items[0].clone();
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: Some(crate::app::NeedsYouInput {
            item_id: item.id,
            host: item.host,
            action: hespa_proto::NeedsYouActionKind::Reply,
            text: "use the staging db".to_owned(),
        }),
    };
    let out = render_lines(120, 40, &state).join("\n");
    assert!(out.contains("Reply › use the staging db"));
    assert!(out.contains("Enter send · Esc cancel"));
}

#[test]
fn needs_you_view_empty_state() {
    let mut state = demo_state();
    state.needs_you = hespa_proto::NeedsYouSnapshot::default();
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    let out = render_lines(120, 40, &state).join("\n");
    assert!(out.contains("All clear. Nothing needs you right now."));
}

#[test]
fn mission_control_lists_every_section() {
    let mut state = demo_state();
    state.modal = Modal::Mission {
        selected: 0,
        confirm_stop: None,
    };
    let out = render_lines(140, 44, &state).join("\n");
    if std::env::var_os("HESPA_PRINT_RENDER").is_some() {
        println!("{out}");
    }
    assert!(out.contains("MISSION CONTROL"));
    assert!(out.contains("ACTIVE TURNS"));
    assert!(out.contains("BACKGROUND TASKS"));
    assert!(out.contains("cargo test --workspace"));
    assert!(
        out.contains("ctx 42%") || out.contains("ctx "),
        "context fill shown"
    );
    assert!(out.contains("x interrupt"));
    assert!(out.contains(&format!("Running {}", state.running_count())));
    // Autopilot: the demo's run waiting for a rate-limit reset.
    assert!(out.contains("WAITING FOR RATE LIMIT RESET (1)"), "{out}");
    assert!(out.contains("Audit WebSocket auth middleware"));
    assert!(out.contains("waiting until "));
}

#[test]
fn mission_control_hints_resume_and_cancel_on_waiting_rows() {
    let mut state = demo_state();
    let idx = state
        .mission_rows()
        .iter()
        .position(|r| matches!(r, crate::app::MissionRow::Waiting(_)))
        .unwrap();
    state.modal = Modal::Mission {
        selected: idx,
        confirm_stop: None,
    };
    let out = render_lines(140, 44, &state).join("\n");
    assert!(out.contains("y resume now   x cancel wait"), "{out}");
}

#[test]
fn mission_control_shows_awaiting_ci_cards_with_pr_round_and_checks() {
    let mut state = demo_state();
    let idx = state
        .mission_rows()
        .iter()
        .position(|r| matches!(r, crate::app::MissionRow::Shipping(_)))
        .unwrap();
    state.modal = Modal::Mission {
        selected: idx,
        confirm_stop: None,
    };
    let out = render_lines(200, 50, &state).join("\n");
    assert!(out.contains("AWAITING CI"), "{out}");
    let row = out
        .lines()
        .find(|l| l.contains("Add retry backoff to webhook sender"))
        .unwrap_or_default();
    assert!(row.contains("pull/128"), "{row}");
    assert!(row.contains("CI round 2"), "{row}");
    assert!(row.contains("failing: clippy"), "{row}");
    assert!(out.contains("Enter open card (PR · CI · merge)"), "{out}");
}

#[test]
fn needs_you_view_shows_stalled_runs() {
    let mut state = demo_state();
    let idx = state
        .needs_you
        .items
        .iter()
        .position(|i| i.kind == hespa_proto::NeedsYouKind::RunStalled)
        .unwrap();
    state.modal = Modal::NeedsYou {
        selected: idx,
        input: None,
    };
    let out = render_lines(160, 50, &state).join("\n");
    // The kind label replaces the redundant "Stalled:" title prefix.
    let row = out
        .lines()
        .find(|l| l.contains("Benchmark Tailscale mesh relay"))
        .unwrap_or_default();
    assert!(row.contains("Stalled"), "{out}");
    assert!(out.contains("Turn watchdog"), "{out}");
}

#[test]
fn config_problems_show_in_the_header_and_their_view() {
    let mut state = demo_state();
    let header = render_lines(160, 40, &state).join("\n");
    assert!(header.contains("! 1 config"), "{header}");
    state.modal = Modal::ConfigIssues { selected: 0 };
    let out = render_lines(160, 40, &state).join("\n");
    assert!(out.contains("CONFIG PROBLEMS"), "{out}");
    assert!(out.contains("Unknown key"), "{out}");
    assert!(out.contains("config.toml:14:1"), "{out}");
    assert!(
        out.contains("did you mean `autopilot.max_restart_resumes`?"),
        "{out}"
    );
    state.config_issues.clear();
    let clean = render_lines(160, 40, &state).join("\n");
    assert!(clean.contains("No configuration problems"), "{clean}");
    assert!(!clean.contains("! 1 config"));
}
