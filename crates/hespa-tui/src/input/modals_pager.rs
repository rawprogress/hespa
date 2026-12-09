//! Keys for the full-output pager (`Modal::OutputPager`).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::actions::copy_to_clipboard;
use crate::app::{AppState, Modal};

/// `j`/`k`/arrows scroll, PgUp/PgDn/Space page, `g`/`G` jump, `/` searches, `n`/`N`
/// step through matches, `c`/`y` copy everything, Esc/`q` close (Esc first cancels a
/// search being typed).
pub(super) fn handle_pager_key(key: KeyEvent, state: &mut AppState) {
    let page = state.last_pager_height.get().max(2).saturating_sub(1) as isize;
    let Modal::OutputPager(pager) = &mut state.modal else {
        return;
    };
    if let Some(input) = &mut pager.search_input {
        match key.code {
            KeyCode::Esc => pager.search_input = None,
            KeyCode::Enter => {
                let query = input.clone();
                pager.search_input = None;
                pager.set_query(&query);
                let found = pager.matches.len();
                state.status_banner = Some(if query.trim().is_empty() {
                    "Search cleared".to_owned()
                } else if found == 0 {
                    format!("No match for \"{}\"", query.trim())
                } else {
                    format!("{found} matching lines · n / N to step")
                });
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => state.modal = Modal::None,
        KeyCode::Down | KeyCode::Char('j') => pager.scroll_by(1),
        KeyCode::Up | KeyCode::Char('k') => pager.scroll_by(-1),
        KeyCode::PageDown | KeyCode::Char(' ' | 'f') => pager.scroll_by(page),
        KeyCode::PageUp | KeyCode::Char('b') => pager.scroll_by(-page),
        KeyCode::Home | KeyCode::Char('g') => pager.scroll = 0,
        KeyCode::End | KeyCode::Char('G') => pager.scroll = pager.max_scroll(),
        KeyCode::Char('/') => pager.search_input = Some(String::new()),
        KeyCode::Char('n') => {
            if !pager.step_match(true) {
                state.status_banner = Some("No search · / to search".to_owned());
            }
        }
        KeyCode::Char('N') => {
            if !pager.step_match(false) {
                state.status_banner = Some("No search · / to search".to_owned());
            }
        }
        KeyCode::Char('c' | 'y') => {
            let text = pager.plain_text();
            let count = pager.lines.len();
            copy_to_clipboard(&text);
            state.status_banner = Some(format!("Copied {count} lines"));
        }
        _ => {}
    }
}
