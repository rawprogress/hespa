//! Render snapshots of key TUI screens (demo mode, fixed terminal size) with `insta`.
//!
//! The existing render tests check for substrings; these pin the whole screen, so any
//! layout, wording or theme change shows up as a reviewable diff. After an intended change:
//!
//! ```sh
//! cargo insta review          # or: INSTA_UPDATE=always cargo test -p hespa-tui snapshot_tests
//! ```
//!
//! Determinism: the demo data is built relative to the current time and rendered right
//! away, so relative times ("2m ago") are stable; wall-clock values (`HH:MM`, dates,
//! weekdays) depend on the clock and the local time zone and are masked width-preserving
//! by [`redact`], so the layout around them is still checked. Versions are pinned, the
//! bots directory is a fake path, and the only host name is the demo's fixed
//! `DEMO_HOST_NAME`, so nothing depends on the machine.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::draw;
use crate::app::{AppState, Focus, Modal, TUI_VERSION};
use crate::theme::Theme;

const W: u16 = 120;
const H: u16 = 36;

fn demo(theme: Theme) -> AppState {
    let mut state = AppState::new(theme, true, PathBuf::from("/demo/bots"));
    state.skip_intro();
    // The daemon runs the same build (no mismatch banner) and the offered update is a fixed
    // version, so a release bump does not touch the snapshots (`text` asserts that the
    // build's own version never appears on screen).
    state.daemon_version = TUI_VERSION.to_owned();
    if let Some(status) = state.update_status.as_mut() {
        status.current_version = TUI_VERSION.to_owned();
        status.latest_version = Some("99.0.0".to_owned());
    }
    state
}

fn buffer(width: u16, height: u16, state: &AppState) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| draw(f, state)).unwrap();
    terminal.backend().buffer().clone()
}

fn rows(buf: &Buffer) -> Vec<String> {
    let area = buf.area;
    (0..area.height)
        .map(|y| {
            let mut line = String::new();
            for x in 0..area.width {
                line.push_str(buf[(x, y)].symbol());
            }
            line.trim_end().to_owned()
        })
        .collect()
}

/// The screen as plain text, wall-clock values masked.
fn text(width: u16, height: u16, state: &AppState) -> String {
    let screen = rows(&buffer(width, height, state)).join("\n");
    assert!(
        !screen.contains(&format!("v{TUI_VERSION}")),
        "the build version leaked into a snapshot:\n{screen}"
    );
    redact(&screen)
}

/// The screen plus a per-cell style map (one letter per distinct fg/bg/modifier combination)
/// and its legend, so theme changes are visible in the snapshot.
fn styled(width: u16, height: u16, state: &AppState) -> String {
    let buf = buffer(width, height, state);
    let mut styles: BTreeMap<String, char> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut map = String::new();
    let letters: Vec<char> = ('a'..='z').chain('A'..='Z').chain('0'..='9').collect();
    for y in 0..buf.area.height {
        let mut line = String::new();
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            let key = format!(
                "fg {} bg {}{}",
                color(cell.fg),
                color(cell.bg),
                modifiers(cell.modifier)
            );
            let next = letters.get(order.len()).copied().unwrap_or('?');
            let letter = *styles.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                next
            });
            line.push(letter);
        }
        map.push_str(&line);
        map.push('\n');
    }
    let mut out = redact(&rows(&buf).join("\n"));
    out.push_str("\n\n--- styles ---\n");
    out.push_str(&map);
    out.push_str("--- legend ---\n");
    for key in &order {
        let _ = writeln!(out, "{} = {key}", styles[key]);
    }
    out
}

fn color(c: Color) -> String {
    match c {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Indexed(i) => format!("idx{i}"),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}

fn modifiers(m: Modifier) -> String {
    if m.is_empty() {
        String::new()
    } else {
        format!(" {m:?}")
    }
}

/// Masks wall-clock values without changing their width: `12:34` → `HH:MM`,
/// `2026-12-11` → `YYYY-MM-DD`, `Mon 12:34` → `Ddd HH:MM`, and second-granularity ages
/// (`0s`, `40s ago`) → `#s` / `##s`, which could tick over on a loaded CI machine
/// between building the demo state and rendering it.
fn redact(screen: &str) -> String {
    let chars: Vec<char> = screen.chars().collect();
    let mut out: Vec<char> = chars.clone();
    let digit = |i: usize| chars.get(i).is_some_and(char::is_ascii_digit);
    let bounded = |start: usize, end: usize| (start == 0 || !digit(start - 1)) && !digit(end);
    let mut i = 0;
    while i < chars.len() {
        // HH:MM
        if digit(i)
            && digit(i + 1)
            && chars.get(i + 2) == Some(&':')
            && digit(i + 3)
            && digit(i + 4)
            && bounded(i, i + 5)
        {
            for (k, c) in "HH:MM".chars().enumerate() {
                out[i + k] = c;
            }
            for (k, day) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                .iter()
                .enumerate()
            {
                let _ = k;
                if i >= 4
                    && chars[i - 4..i - 1].iter().collect::<String>() == *day
                    && chars[i - 1] == ' '
                {
                    for (k, c) in "Ddd".chars().enumerate() {
                        out[i - 4 + k] = c;
                    }
                }
            }
            i += 5;
            continue;
        }
        // Ages in whole seconds: ` 40s`, `(0s ago`.
        if digit(i) && (i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '(') {
            let mut j = i;
            while digit(j) {
                j += 1;
            }
            if chars.get(j) == Some(&'s') && !chars.get(j + 1).is_some_and(|c| c.is_alphanumeric())
            {
                for slot in out.iter_mut().take(j).skip(i) {
                    *slot = '#';
                }
                i = j + 1;
                continue;
            }
        }
        // YYYY-MM-DD
        if (0..4).all(|k| digit(i + k))
            && chars.get(i + 4) == Some(&'-')
            && digit(i + 5)
            && digit(i + 6)
            && chars.get(i + 7) == Some(&'-')
            && digit(i + 8)
            && digit(i + 9)
            && bounded(i, i + 10)
        {
            for (k, c) in "YYYY-MM-DD".chars().enumerate() {
                out[i + k] = c;
            }
            i += 10;
            continue;
        }
        i += 1;
    }
    out.into_iter().collect()
}

async fn press(state: &mut AppState, code: KeyCode) {
    crate::input::handle_key(KeyEvent::new(code, KeyModifiers::NONE), state, None).await;
}

#[test]
fn redaction_masks_clock_values_and_keeps_width() {
    let masked =
        redact("at 09:41 on 2026-12-11, Fri 23:59; port 7420, v1.2.3, 123:45, 1.8s, 0s 40s ago");
    assert_eq!(
        masked,
        "at HH:MM on YYYY-MM-DD, Ddd HH:MM; port 7420, v1.2.3, 123:45, 1.8s, #s ##s ago"
    );
}

#[test]
fn snapshot_chat_with_tool_cards_diff_and_permission_prompt() {
    // The demo's main session: Bash and Edit tool cards (with the inline diff), Markdown
    // table and code block, turn usage, and two pending permission prompts.
    insta::assert_snapshot!("chat_dark", text(W, H, &demo(Theme::neutral())));
}

#[test]
fn snapshot_dark_and_light_theme_styles() {
    insta::assert_snapshot!(
        "theme_dark_styled",
        styled(100, 30, &demo(Theme::neutral()))
    );
    insta::assert_snapshot!("theme_light_styled", styled(100, 30, &demo(Theme::light())));
}

#[test]
fn snapshot_chat_light() {
    insta::assert_snapshot!("chat_light", text(W, H, &demo(Theme::light())));
}

#[test]
fn snapshot_needs_you_and_mission_control() {
    let mut state = demo(Theme::neutral());
    state.modal = Modal::NeedsYou {
        selected: 0,
        input: None,
    };
    insta::assert_snapshot!("needs_you", text(W, H, &state));
    state.modal = Modal::Mission {
        selected: 0,
        confirm_stop: None,
    };
    insta::assert_snapshot!("mission_control", text(W, H, &state));
}

#[test]
fn snapshot_quota_modal() {
    let mut state = demo(Theme::neutral());
    state.modal = Modal::Quota;
    // Reset times late in the day fall on the next day and gain a weekday
    // (`Ddd HH:MM`): show them like same-day ones so the snapshot does not depend on
    // the time of day.
    let screen = text(W, H, &state).replace("resets Ddd HH:MM", "resets HH:MM");
    insta::assert_snapshot!("quota", screen);
}

#[test]
fn snapshot_bot_create_edit_and_endpoint_forms() {
    let mut state = demo(Theme::neutral());
    state.open_create_bot_modal();
    insta::assert_snapshot!("bot_create", text(W, H, &state));

    let mut state = demo(Theme::neutral());
    assert!(state.open_edit_bot_modal());
    insta::assert_snapshot!("bot_edit", text(W, H, &state));

    let mut state = demo(Theme::neutral());
    state.open_create_endpoint_bot("venice", None);
    insta::assert_snapshot!("endpoint_bot_create", text(W, H, &state));

    let mut state = demo(Theme::neutral());
    let endpoint_bot = state
        .bots
        .iter()
        .find(|b| b.openai_endpoint().is_some())
        .cloned()
        .expect("the demo has an endpoint bot");
    assert!(state.open_edit_endpoint_bot(&endpoint_bot));
    insta::assert_snapshot!("endpoint_bot_edit", text(W, H, &state));
}

#[tokio::test]
async fn snapshot_command_menu() {
    let mut state = demo(Theme::neutral());
    state.focus = Focus::Composer;
    press(&mut state, KeyCode::Char('/')).await;
    insta::assert_snapshot!("command_menu", text(W, H, &state));
    for c in "mo".chars() {
        press(&mut state, KeyCode::Char(c)).await;
    }
    insta::assert_snapshot!("command_menu_filtered", text(W, H, &state));
}

#[tokio::test]
async fn snapshot_command_palette() {
    let mut state = demo(Theme::neutral());
    state.modal = Modal::CommandPalette {
        query: String::new(),
        selected: 0,
    };
    insta::assert_snapshot!("command_palette", text(W, H, &state));
}

/// Selects the demo thread `title` (the `ws-auth-audit` thread carries an attached sketch
/// and a tool screenshot).
fn select_thread(state: &mut AppState, title: &str) {
    let sid = state
        .sessions_by_bot
        .values()
        .flatten()
        .find(|s| s.title == title)
        .map(|s| s.id)
        .unwrap();
    state.selected_session_id = Some(sid);
}

/// Half-block thumbnails with both demo images decoded synchronously.
fn demo_with_halfblock_images() -> AppState {
    use crate::images::{InlineImages, RenderMode, demo_asset, thread_images};
    let mut state = demo(Theme::neutral());
    select_thread(&mut state, "ws-auth-audit");
    state.images.init_for_tests(
        ratatui_image::picker::Picker::halfblocks(),
        RenderMode::Halfblocks,
    );
    let sid = state.selected_session_id.unwrap();
    let images = thread_images(sid, &state.events_by_session[&sid]);
    assert_eq!(images.len(), 2);
    for image in &images {
        let bytes = demo_asset(image.source.path()).unwrap();
        state.images.load_now(
            image,
            bytes,
            &[
                (InlineImages::thumb_size(), false),
                (ratatui::layout::Size::new(W - 2, H - 4), true),
            ],
        );
    }
    state
}

#[test]
fn snapshot_chat_images_halfblocks_and_scroll_clipping() {
    // Newest image (tool screenshot) at the bottom of the thread.
    let mut state = demo_with_halfblock_images();
    insta::assert_snapshot!("chat_image_halfblocks_bottom", text(W, H, &state));
    // The attached sketch in the first user message, at the top.
    state.scroll_offset = u16::MAX;
    insta::assert_snapshot!("chat_image_halfblocks_top", text(W, H, &state));
    // Scrolled so the screenshot is cut by the bottom edge: only its visible rows draw.
    state.scroll_offset = 4;
    let screen = text(W, H, &state);
    assert!(screen.contains('▀'), "{screen}");
    insta::assert_snapshot!("chat_image_halfblocks_clipped", screen);
}

#[test]
fn snapshot_chat_image_placeholder_lines() {
    // No graphics (dumb terminal, `image_protocol = "off"`): one metadata line per image.
    let mut state = demo(Theme::neutral());
    select_thread(&mut state, "ws-auth-audit");
    let screen = text(W, H, &state);
    assert!(!screen.contains('▀'));
    insta::assert_snapshot!("chat_image_placeholder", screen);
}

#[test]
fn snapshot_image_viewer_overlay() {
    let mut state = demo_with_halfblock_images();
    assert!(crate::input::modals_image::open_image_viewer(
        &mut state, None
    ));
    insta::assert_snapshot!("image_viewer_halfblocks", text(W, H, &state));
    // Off: metadata and how to open it externally.
    state.images.mode = crate::images::RenderMode::Placeholder;
    insta::assert_snapshot!("image_viewer_off", text(W, H, &state));
}
