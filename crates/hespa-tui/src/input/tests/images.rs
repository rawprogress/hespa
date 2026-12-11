//! Image viewer: opening from the chat (click, `v`, `/image`) and its keys.

use super::*;
use crate::images::{InlineImages, RenderMode, demo_asset, thread_images};
use ratatui_image::picker::Picker;

fn demo_thread_with_thumbnails() -> AppState {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.motion.intro = None;
    let sid = state
        .sessions_by_bot
        .values()
        .flatten()
        .find(|s| s.title == "ws-auth-audit")
        .map(|s| s.id)
        .unwrap();
    state.selected_session_id = Some(sid);
    state
        .images
        .init_for_tests(Picker::halfblocks(), RenderMode::Halfblocks);
    for image in thread_images(sid, &state.events_by_session[&sid]) {
        let bytes = demo_asset(image.source.path()).unwrap();
        state
            .images
            .load_now(&image, bytes, &[(InlineImages::thumb_size(), false)]);
    }
    state
}

fn viewer_index(state: &AppState) -> Option<(usize, usize)> {
    match &state.modal {
        Modal::ImageViewer(v) => Some((v.index, v.images.len())),
        _ => None,
    }
}

#[tokio::test]
async fn viewer_keys_step_wrap_copy_path_and_close() {
    let mut state = demo_thread_with_thumbnails();
    assert!(super::super::modals_image::open_image_viewer(
        &mut state, None
    ));
    assert_eq!(viewer_index(&state), Some((1, 2)));

    handle_key(press(KeyCode::Right), &mut state, None).await;
    assert_eq!(
        viewer_index(&state),
        Some((0, 2)),
        "→ wraps to the first image"
    );
    handle_key(press(KeyCode::Left), &mut state, None).await;
    assert_eq!(viewer_index(&state), Some((1, 2)));
    handle_key(press(KeyCode::Char('h')), &mut state, None).await;
    assert_eq!(viewer_index(&state), Some((0, 2)));
    handle_key(press(KeyCode::Char('G')), &mut state, None).await;
    assert_eq!(viewer_index(&state), Some((1, 2)));

    handle_key(press(KeyCode::Char('s')), &mut state, None).await;
    assert_eq!(
        super::super::actions::take_test_clipboard().as_deref(),
        Some("/tmp/hespa-demo/image-1a2b3c4d.png")
    );
    assert!(
        viewer_index(&state).is_some(),
        "copying keeps the viewer open"
    );

    // Typing never leaks into the composer while the viewer is open.
    handle_key(press(KeyCode::Char('x')), &mut state, None).await;
    assert!(state.composer.is_empty());

    handle_key(press(KeyCode::Esc), &mut state, None).await;
    assert_eq!(state.modal, Modal::None);
}

#[tokio::test]
async fn v_in_chat_opens_the_image_on_screen_and_q_closes() {
    let mut state = demo_thread_with_thumbnails();
    state.focus = Focus::Chat;
    // Bottom of the thread: the tool screenshot is on screen.
    draw_frame(120, 40, &state);
    handle_key(press(KeyCode::Char('v')), &mut state, None).await;
    let Modal::ImageViewer(viewer) = &state.modal else {
        panic!("viewer expected");
    };
    assert_eq!(viewer.current().unwrap().filename, "image-1a2b3c4d.png");
    handle_key(press(KeyCode::Char('q')), &mut state, None).await;
    assert_eq!(state.modal, Modal::None);

    // Top of the thread: the attached sketch is the image on screen.
    state.scroll_offset = u16::MAX;
    draw_frame(120, 40, &state);
    handle_key(press(KeyCode::Char('v')), &mut state, None).await;
    let Modal::ImageViewer(viewer) = &state.modal else {
        panic!("viewer expected");
    };
    assert_eq!(viewer.current().unwrap().filename, "auth-flow.png");
}

#[tokio::test]
async fn clicking_a_thumbnail_or_caption_opens_the_viewer_and_keeps_selection_elsewhere() {
    let mut state = demo_thread_with_thumbnails();
    draw_frame(120, 40, &state);
    let area = state.last_chat_area.get();
    let hits = state.last_chat_hit_rows.borrow().clone();
    let thumb_row = hits
        .iter()
        .position(|h| matches!(h, Some(ChatRowTarget::ImageThumb { row: 3, .. })))
        .expect("thumbnail rows on screen");
    let caption_row = hits
        .iter()
        .position(|h| matches!(h, Some(ChatRowTarget::Image(_))))
        .expect("caption on screen");
    assert!(caption_row > thumb_row, "caption sits under the thumbnail");
    let text_row = hits
        .iter()
        .position(Option::is_none)
        .expect("a plain text row");

    handle_mouse(
        left_click(area.x + 6, area.y + thumb_row as u16),
        &mut state,
        None,
    )
    .await;
    assert_eq!(viewer_index(&state), Some((1, 2)));
    state.modal = Modal::None;

    handle_mouse(
        left_click(area.x + 4, area.y + caption_row as u16),
        &mut state,
        None,
    )
    .await;
    assert!(viewer_index(&state).is_some());
    state.modal = Modal::None;

    // A press on ordinary text still starts a text selection, not the viewer.
    state.chat_last_click = None;
    handle_mouse(
        left_click(area.x + 4, area.y + text_row as u16),
        &mut state,
        None,
    )
    .await;
    assert_eq!(state.modal, Modal::None);
    assert!(state.chat_selection.is_some());
}

#[tokio::test]
async fn mouse_wheel_steps_through_images_in_the_viewer() {
    let mut state = demo_thread_with_thumbnails();
    assert!(super::super::modals_image::open_image_viewer(
        &mut state, None
    ));
    let wheel = |kind| MouseEvent {
        kind,
        column: 10,
        row: 10,
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse(wheel(MouseEventKind::ScrollUp), &mut state, None).await;
    assert_eq!(viewer_index(&state), Some((0, 2)));
    handle_mouse(wheel(MouseEventKind::ScrollDown), &mut state, None).await;
    assert_eq!(viewer_index(&state), Some((1, 2)));
}

#[tokio::test]
async fn image_slash_command_without_images_reports_it() {
    let mut state = AppState::new(Theme::neutral(), true, PathBuf::from("/tmp/bots"));
    state.motion.intro = None;
    assert!(!super::super::modals_image::open_image_viewer(
        &mut state, None
    ));
    assert_eq!(
        state.status_banner.as_deref(),
        Some("No images in this thread")
    );
    assert_eq!(state.modal, Modal::None);
}
