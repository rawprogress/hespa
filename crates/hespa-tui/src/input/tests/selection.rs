//! Mouse selection in the chat transcript: screen drags map to plain transcript text.

use super::*;
use crate::input::actions::take_test_clipboard;
use hespa_proto::SessionEvent;

const PARAGRAPH: &str = "Alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima \
mike november oscar papa quebec romeo sierra tango uniform victor whiskey xray yankee zulu \
see src/parser.rs:42 for the omega fix.";

fn reply_text() -> String {
    format!("{PARAGRAPH}\n\n```rust\nfn main() {{\n    println!(\"hi\");\n}}\n```\n\nDone here.")
}

fn ev(seq: i64, session_id: Uuid, payload: EventPayload) -> SessionEvent {
    SessionEvent {
        seq,
        session_id,
        ts: chrono::Utc::now(),
        payload,
    }
}

/// Demo state whose active session holds one user prompt and one reply with a wrapped
/// paragraph and a fenced code block.
#[allow(clippy::unwrap_used)]
fn transcript_state() -> AppState {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    let sid = state.selected_session_id.unwrap();
    state.events_by_session.insert(
        sid,
        vec![
            ev(
                1,
                sid,
                EventPayload::UserMessage {
                    text: "please fix the parser".to_owned(),
                    attachments: Vec::new(),
                    steered: false,
                    delivery_id: Uuid::new_v4(),
                    origin: None,
                },
            ),
            ev(
                2,
                sid,
                EventPayload::AssistantText {
                    text: reply_text(),
                    thinking_duration_ms: None,
                },
            ),
        ],
    );
    state.stream_buffer.remove(&sid);
    state.thinking_buffer.remove(&sid);
    state.focus = Focus::Chat;
    state
}

const W: u16 = 90;
const H: u16 = 40;

#[allow(clippy::unwrap_used)]
fn frame(state: &AppState) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(W, H)).unwrap();
    terminal.draw(|f| ui::draw(f, state)).unwrap();
    terminal.backend().buffer().clone()
}

/// Screen cell of the first character of `needle` inside the chat column.
#[allow(clippy::unwrap_used)]
fn find(state: &AppState, needle: &str) -> (u16, u16) {
    let buf = frame(state);
    let chat = state.last_chat_area.get();
    let chars: Vec<String> = needle.chars().map(String::from).collect();
    for y in chat.y..chat.y + chat.height {
        for x in chat.x..chat.x + chat.width {
            let hit = chars.iter().enumerate().all(|(i, c)| {
                let cx = x + i as u16;
                cx < chat.x + chat.width && buf[(cx, y)].symbol() == c
            });
            if hit {
                return (x, y);
            }
        }
    }
    panic!("{needle:?} not on screen");
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

async fn press(state: &mut AppState, (x, y): (u16, u16)) {
    handle_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), x, y),
        state,
        None,
    )
    .await;
}

async fn drag(state: &mut AppState, (x, y): (u16, u16)) {
    handle_mouse(
        mouse(MouseEventKind::Drag(MouseButton::Left), x, y),
        state,
        None,
    )
    .await;
}

async fn release(state: &mut AppState, (x, y): (u16, u16)) {
    handle_mouse(
        mouse(MouseEventKind::Up(MouseButton::Left), x, y),
        state,
        None,
    )
    .await;
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn drag_across_a_wrapped_paragraph_and_a_code_block_copies_plain_text() {
    let mut state = transcript_state();
    let start = find(&state, "Alpha");
    let close = find(&state, "}");
    // The paragraph is wider than the column: it really wraps.
    assert_ne!(find(&state, "zulu").1, start.1);

    take_test_clipboard();
    press(&mut state, start).await;
    drag(&mut state, (start.0 + 3, start.1 + 1)).await;
    drag(&mut state, close).await;
    release(&mut state, close).await;

    let copied = take_test_clipboard().unwrap();
    assert_eq!(
        copied,
        format!("{PARAGRAPH}\n\nfn main() {{\n    println!(\"hi\");\n}}")
    );
    assert_eq!(
        state.status_banner.as_deref(),
        Some(format!("Copied {} characters", copied.chars().count()).as_str())
    );

    // The selection stays highlighted with the theme's selection colours.
    let buf = frame(&state);
    let cell = &buf[(start.0 + 1, start.1)];
    assert_eq!(cell.bg, state.theme.accent_secondary);
    assert_eq!(cell.fg, state.theme.bg);
    // Frames stay unpainted: the code border left of `}`.
    assert_ne!(buf[(close.0 - 2, close.1)].bg, state.theme.accent_secondary);
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn drag_across_messages_drops_rails_and_badges() {
    let mut state = transcript_state();
    let start = find(&state, "please");
    let end = find(&state, "bravo");
    take_test_clipboard();
    press(&mut state, start).await;
    drag(&mut state, (end.0 + 4, end.1)).await;
    release(&mut state, (end.0 + 4, end.1)).await;
    let copied = take_test_clipboard().unwrap();
    assert!(copied.starts_with("please fix the parser\n"), "{copied:?}");
    assert!(copied.ends_with("Alpha bravo"), "{copied:?}");
    assert!(!copied.contains('┃') && !copied.contains('─'), "{copied:?}");
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn partial_drag_backwards_selects_between_the_two_cells() {
    let mut state = transcript_state();
    let from = find(&state, "charlie");
    let to = find(&state, "bravo");
    take_test_clipboard();
    press(&mut state, (from.0 + 6, from.1)).await;
    drag(&mut state, to).await;
    release(&mut state, to).await;
    assert_eq!(take_test_clipboard().as_deref(), Some("bravo charlie"));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn double_click_selects_a_path_and_triple_click_the_whole_line() {
    let mut state = transcript_state();
    let at = find(&state, "parser.rs");
    take_test_clipboard();
    press(&mut state, at).await;
    release(&mut state, at).await;
    press(&mut state, at).await;
    release(&mut state, at).await;
    assert_eq!(take_test_clipboard().as_deref(), Some("src/parser.rs:42"));
    assert_eq!(state.status_banner.as_deref(), Some("Copied 16 characters"));

    press(&mut state, at).await;
    release(&mut state, at).await;
    assert_eq!(take_test_clipboard().as_deref(), Some(PARAGRAPH));
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn esc_and_clicks_clear_the_selection() {
    let mut state = transcript_state();
    let at = find(&state, "Alpha");
    press(&mut state, at).await;
    drag(&mut state, (at.0 + 10, at.1)).await;
    release(&mut state, (at.0 + 10, at.1)).await;
    assert!(state.visible_chat_selection().is_some());

    handle_key(key(KeyCode::Esc), &mut state, None).await;
    assert!(state.chat_selection.is_none());
    assert_eq!(state.status_banner.as_deref(), Some("Selection cleared"));

    press(&mut state, at).await;
    drag(&mut state, (at.0 + 10, at.1)).await;
    release(&mut state, (at.0 + 10, at.1)).await;
    let elsewhere = find(&state, "Done");
    press(&mut state, elsewhere).await;
    release(&mut state, elsewhere).await;
    assert!(state.visible_chat_selection().is_none());
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn a_click_on_a_code_block_still_copies_the_whole_block() {
    let mut state = transcript_state();
    let at = find(&state, "println");
    take_test_clipboard();
    press(&mut state, at).await;
    release(&mut state, at).await;
    assert_eq!(
        take_test_clipboard().as_deref(),
        Some("fn main() {\n    println!(\"hi\");\n}")
    );
    assert!(state.chat_selection.is_none());
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn dragging_past_the_bottom_edge_scrolls_and_extends_the_selection() {
    let mut state = transcript_state();
    let sid = state.selected_session_id.unwrap();
    let events = (1..=60)
        .map(|seq| {
            ev(
                seq,
                sid,
                EventPayload::AssistantText {
                    text: format!("line number {seq}"),
                    thinking_duration_ms: None,
                },
            )
        })
        .collect();
    state.events_by_session.insert(sid, events);
    frame(&state);
    state.scroll_up(20);
    let at = find(&state, "line number");
    let chat = state.last_chat_area.get();
    let offset_before = state.scroll_offset;

    press(&mut state, at).await;
    drag(&mut state, (at.0, chat.y + chat.height + 2)).await;
    assert!(
        state.scroll_offset < offset_before,
        "dragging below scrolls down"
    );
    let later = std::time::Instant::now() + std::time::Duration::from_millis(200);
    state.autoscroll_chat_selection(later);
    assert!(
        state.scroll_offset < offset_before - 1,
        "holding it there keeps scrolling"
    );
    let sel = state.visible_chat_selection().unwrap();
    assert!(sel.head.row > sel.anchor.row);
    release(&mut state, (at.0, chat.y + chat.height + 2)).await;
    assert!(
        state
            .status_banner
            .as_deref()
            .unwrap()
            .starts_with("Copied")
    );
}

#[tokio::test]
async fn wheel_scrolling_keeps_working_with_a_selection() {
    let mut state = transcript_state();
    let at = find(&state, "Alpha");
    press(&mut state, at).await;
    drag(&mut state, (at.0 + 5, at.1)).await;
    release(&mut state, (at.0 + 5, at.1)).await;
    handle_mouse(
        mouse(MouseEventKind::ScrollUp, at.0, at.1),
        &mut state,
        None,
    )
    .await;
    assert!(state.visible_chat_selection().is_some());
}

#[tokio::test]
async fn slash_mouse_turns_capture_on_off_and_toggles() {
    let mut state = transcript_state();
    let (tx, _rx) = mpsc::channel::<ClientFrame>(8);
    for (cmd, expected) in [
        ("/mouse off", false),
        ("/mouse on", true),
        ("/mouse toggle", false),
        ("/mouse TOGGLE", true),
    ] {
        state.composer_clear();
        state.composer_insert_str(cmd);
        state.focus = Focus::Composer;
        handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
        assert_eq!(state.mouse_capture_enabled, expected, "{cmd}");
    }
    // A bare `/mouse` (picked from the popup) toggles as well.
    assert_eq!(
        crate::app::parse_slash_command("/mouse"),
        Some(crate::app::SlashCommand::Mouse(String::new()))
    );
    state.composer_insert_str("/mouse sideways");
    handle_key(key(KeyCode::Enter), &mut state, Some(&tx)).await;
    assert!(state.mouse_capture_enabled);
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Usage: /mouse on | off | toggle")
    );
}
