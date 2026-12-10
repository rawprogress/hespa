use super::*;
use crate::app::{
    Focus, HostsModalMode, LibraryModalMode, MemoryModalMode, Modal, PermissionRejectDraft,
    RoomsModalMode,
};
use crate::theme::Theme;
use chrono::Utc;
use hespa_proto::{EventPayload, SessionEvent, SlashCommandInfo, TurnUsage};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use std::path::PathBuf;
use uuid::Uuid;

mod chat;
mod composer;
mod kanban;
mod layout;
mod modals;
mod perf;
mod tasks;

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

fn is_cjk_or_kana(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F | 0x30A0..=0x30FF | 0x4E00..=0x9FFF | 0x3400..=0x4DBF
    )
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
