//! Full repaints after the terminal wiped its screen behind the TUI's back (e.g. `Cmd+K`).

use super::*;
use crate::{note_terminal_event, render_frame};
use crossterm::event::Event;
use ratatui::buffer::Buffer;

fn demo_state() -> AppState {
    AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"))
}

/// What a fresh terminal shows for `state`: the frame a full repaint must reproduce.
#[allow(clippy::unwrap_used)]
fn fresh_frame(state: &AppState) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| ui::draw(f, state)).unwrap();
    terminal.backend().buffer().clone()
}

/// A terminal that already showed one frame and then had its screen cleared by the
/// terminal itself, without ratatui knowing.
#[allow(clippy::unwrap_used)]
fn wiped_terminal(state: &mut AppState) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    render_frame(&mut terminal, state).unwrap();
    ratatui::backend::Backend::clear(terminal.backend_mut()).unwrap();
    terminal
}

#[test]
#[allow(clippy::unwrap_used)]
fn wiped_screen_stays_blank_without_a_repaint_request() {
    let mut state = demo_state();
    let mut terminal = wiped_terminal(&mut state);
    render_frame(&mut terminal, &mut state).unwrap();
    // The diffing renderer sees no change and writes nothing: the bug this guards against.
    assert_ne!(terminal.backend().buffer(), &fresh_frame(&state));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn ctrl_l_repaints_every_cell_after_a_terminal_clear() {
    let mut state = demo_state();
    let mut terminal = wiped_terminal(&mut state);

    let quit = handle_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
        &mut state,
        None,
    )
    .await;
    assert!(!quit);
    assert!(state.full_redraw_pending);
    // In the chat view Ctrl+L keeps opening the model picker.
    assert!(matches!(state.modal, Modal::ModelPicker { .. }));

    render_frame(&mut terminal, &mut state).unwrap();
    assert!(!state.full_redraw_pending, "the request is consumed");
    assert_eq!(terminal.backend().buffer(), &fresh_frame(&state));
}

#[tokio::test]
async fn ctrl_l_requests_a_repaint_inside_modals_too() {
    let mut state = demo_state();
    state.modal = Modal::Help;
    handle_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
        &mut state,
        None,
    )
    .await;
    assert!(state.take_full_redraw());
}

#[tokio::test]
async fn ctrl_k_opens_the_menu_and_repaints() {
    let mut state = demo_state();
    handle_key(
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(state.modal, Modal::CommandPalette { .. }));
    assert!(state.take_full_redraw());
}

#[tokio::test]
async fn forwarded_cmd_k_acts_like_ctrl_k() {
    let mut state = demo_state();
    state.focus = Focus::Composer;
    let composer_before = state.composer.clone();
    handle_key(
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::SUPER),
        &mut state,
        None,
    )
    .await;
    assert!(matches!(state.modal, Modal::CommandPalette { .. }));
    assert!(state.take_full_redraw());
    assert_eq!(state.composer, composer_before, "no stray `k` in the draft");
}

#[test]
#[allow(clippy::unwrap_used)]
fn focus_gained_and_resize_repaint_every_cell() {
    let mut state = demo_state();
    note_terminal_event(&Event::FocusLost, &mut state);
    assert!(!state.full_redraw_pending);

    let mut terminal = wiped_terminal(&mut state);
    note_terminal_event(&Event::FocusGained, &mut state);
    render_frame(&mut terminal, &mut state).unwrap();
    assert_eq!(terminal.backend().buffer(), &fresh_frame(&state));

    note_terminal_event(&Event::Resize(100, 30), &mut state);
    assert!(state.take_full_redraw());
}
