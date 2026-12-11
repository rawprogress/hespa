//! Image viewer (`Modal::ImageViewer`): opening it from the chat and its keys.

use crossterm::event::{KeyCode, KeyEvent};

use super::actions::{copy_to_clipboard, open_deliverable_path};
use crate::app::{AppState, ChatRowTarget, Modal};
use crate::images::{ImageRef, ImageViewerState, demo_asset, thread_images};

/// Images of the active thread in transcript order.
pub(crate) fn active_thread_images(state: &AppState) -> Vec<ImageRef> {
    let Some(sid) = state.active_session_id() else {
        return Vec::new();
    };
    state
        .events_by_session
        .get(&sid)
        .map(|events| thread_images(sid, events))
        .unwrap_or_default()
}

/// Opens the viewer at the image `key` (the newest image when `None` or unknown). Returns
/// `false` (with a status line) when the thread has no images.
pub(crate) fn open_image_viewer(state: &mut AppState, key: Option<&str>) -> bool {
    match ImageViewerState::open(active_thread_images(state), key) {
        Some(viewer) => {
            state.modal = Modal::ImageViewer(Box::new(viewer));
            true
        }
        None => {
            state.status_banner = Some("No images in this thread".to_owned());
            false
        }
    }
}

/// Key of the image nearest the bottom of the visible chat rows, if any is on screen.
pub(crate) fn visible_image_key(state: &AppState) -> Option<String> {
    state
        .last_chat_hit_rows
        .borrow()
        .iter()
        .rev()
        .find_map(|hit| match hit {
            Some(ChatRowTarget::ImageThumb { key, .. } | ChatRowTarget::Image(key)) => {
                Some(key.clone())
            }
            _ => None,
        })
}

/// `v` in the chat: the image on screen (nearest the bottom), else the newest one.
pub(crate) fn view_image_from_chat(state: &mut AppState) {
    let key = visible_image_key(state);
    if open_image_viewer(state, key.as_deref()) {
        state.trigger_modal_scrim();
    }
}

/// Opens `image` with the system viewer (`open` on macOS, `xdg-open` elsewhere). Demo
/// images are written to a temp file first; images only on a remote daemon's machine
/// cannot be opened locally.
fn open_externally(image: &ImageRef, state: &mut AppState) {
    if state.demo_mode {
        let Some(bytes) = demo_asset(image.source.path()) else {
            state.status_banner = Some("Demo image not found".to_owned());
            return;
        };
        let dir = std::env::temp_dir().join("hespa-demo");
        let path = dir.join(&image.filename);
        if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&path, bytes).is_err() {
            state.status_banner = Some("Could not write the demo image".to_owned());
            return;
        }
        open_deliverable_path(&path.to_string_lossy(), state);
        return;
    }
    let path = image.source.path();
    if std::path::Path::new(path).is_file() {
        open_deliverable_path(path, state);
    } else {
        state.status_banner = Some(format!(
            "The image is on the daemon's machine ({path}); press s to copy the path"
        ));
    }
}

/// ←/→ (h/l, also ↑/↓ and PgUp/PgDn) step through the thread's images, `o` opens the
/// image in the system viewer, `s`/`c`/`y` copy its path, Esc/`q`/`v` close.
pub(super) fn handle_image_viewer_key(key: KeyEvent, state: &mut AppState) {
    let Modal::ImageViewer(viewer) = &mut state.modal else {
        return;
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('q' | 'v') => state.modal = Modal::None,
        KeyCode::Right | KeyCode::Down | KeyCode::PageDown | KeyCode::Char('l' | 'j' | ' ') => {
            viewer.step(true);
        }
        KeyCode::Left | KeyCode::Up | KeyCode::PageUp | KeyCode::Char('h' | 'k') => {
            viewer.step(false);
        }
        KeyCode::Home | KeyCode::Char('g') => viewer.index = 0,
        KeyCode::End | KeyCode::Char('G') => viewer.index = viewer.images.len().saturating_sub(1),
        KeyCode::Char('o') | KeyCode::Enter => {
            if let Some(image) = viewer.current().cloned() {
                open_externally(&image, state);
            }
        }
        KeyCode::Char('s' | 'c' | 'y') => {
            if let Some(image) = viewer.current() {
                let path = image.source.path().to_owned();
                copy_to_clipboard(&path);
                state.status_banner = Some(format!("Copied image path {path}"));
            }
        }
        _ => {}
    }
}

/// Mouse wheel in the viewer: up = previous, down = next image.
pub(super) fn scroll_image_viewer(state: &mut AppState, scroll_up: bool) {
    if let Modal::ImageViewer(viewer) = &mut state.modal {
        viewer.step(!scroll_up);
    }
}
