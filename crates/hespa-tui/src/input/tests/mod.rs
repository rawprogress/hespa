use super::actions::base64_encode;
use super::{handle_key, handle_mouse, handle_paste};
use crate::app::{
    AppState, ChatRowTarget, EmptyChatAction, Focus, HostsModalMode, LibraryModalMode,
    MemoryModalMode, Modal, RoomsModalMode, TopNavTab,
};
use crate::theme::Theme;
use crate::ui;
use crate::ws::reconnect_delay_ms;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use hespa_proto::{
    ClientFrame, EngineKind, EventPayload, InboxMode, PermissionBehavior, PermissionMode,
    ReasoningEffort, ServerFrame, SessionStatus, SlashCommandInfo, WorktreeActionKind,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::PathBuf;
use tokio::sync::mpsc;
use uuid::Uuid;

mod bots;
mod composer;
mod endpoint;
mod frames;
mod images;
mod kanban;
mod memory;
mod message_actions;
mod modals;
mod navigation;
mod prompts;
mod redraw;
mod selection;

fn draw_frame(width: u16, height: u16, state: &AppState) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, state)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect()
}

fn left_click(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Live (non-demo) state whose active session has exactly `perms` pending.
fn live_prompt_state(perms: Vec<hespa_proto::PendingPermission>) -> (AppState, Uuid) {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.demo_mode = false;
    state.focus = Focus::Composer;
    let sid = state.selected_session_id.unwrap();
    let perms = perms
        .into_iter()
        .map(|mut p| {
            p.session_id = sid;
            p
        })
        .collect();
    state.pending_permissions.insert(sid, perms);
    (state, sid)
}

async fn press_key(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, code: KeyCode) {
    handle_key(KeyEvent::new(code, KeyModifiers::NONE), state, Some(tx)).await;
}

async fn type_text(state: &mut AppState, tx: &mpsc::Sender<ClientFrame>, text: &str) {
    for c in text.chars() {
        press_key(state, tx, KeyCode::Char(c)).await;
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}
