//! Drawing images: thumbnails over the rows the chat reserved for them, and the
//! full-screen viewer.
//!
//! Thumbnails use `ratatui-image`'s sliced protocols, so an image scrolled half out of the
//! chat shows exactly its visible rows with every protocol and nothing smears: the rows
//! that scroll away are ordinary cells again on the next frame and get overwritten. Pixel
//! protocols (Kitty, iTerm2, Sixel) are only drawn when nothing paints over the chat
//! afterwards (dialogs, popups, the intro, view sweeps): those would leave the escape cell
//! in place while their own cells change, which is what makes images ghost. Half blocks are
//! plain cells and always drawn.

use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::{Rect, Size};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui_image::sliced::{SignedPosition, SlicedImage};

use super::{Drawable, ImageViewerState, InlineImages, RenderMode, image_caption};
use crate::app::{AppState, ChatRowTarget, Modal};
use crate::ui::widgets::fill_surface;

/// `true` when pixel protocols may draw into the chat this frame.
fn graphics_allowed(state: &AppState) -> bool {
    state.modal == Modal::None
        && state.btw_overlay.is_none()
        && state.motion.intro.is_none()
        && state.motion.view_sweep.is_none()
        && !state.slash_popup_active()
        && !state.context_ref_popup_active()
}

/// Muted one-line label at `(x, y)`, clipped to `area`.
fn label(frame: &mut Frame<'_>, area: Rect, x: u16, y: u16, text: &str, style: Style) {
    if y < area.y || y >= area.bottom() || x >= area.right() {
        return;
    }
    let width = area.right().saturating_sub(x);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(text.to_owned(), style))),
        Rect::new(x, y, width, 1),
    );
}

/// Draws the thumbnails whose reserved rows are visible. `hits` holds the hit target of
/// every visible chat row, top to bottom, as drawn into `text_area`.
pub(crate) fn paint_chat_images(
    frame: &mut Frame<'_>,
    text_area: Rect,
    hits: &[Option<ChatRowTarget>],
    state: &AppState,
) {
    let images = &state.images;
    if !images.thumbnails_enabled() {
        return;
    }
    let t = &state.theme;
    let muted = Style::default()
        .fg(t.text_muted)
        .add_modifier(Modifier::ITALIC);
    let pixels_ok = matches!(images.mode, RenderMode::Halfblocks) || graphics_allowed(state);
    let mut done: HashSet<&str> = HashSet::new();
    for (row_idx, hit) in hits.iter().enumerate() {
        let Some(ChatRowTarget::ImageThumb { key, row, indent }) = hit else {
            continue;
        };
        if !done.insert(key.as_str()) {
            continue;
        }
        let Some(image) = images.registered(key) else {
            continue;
        };
        let first_y = text_area.y.saturating_add(row_idx as u16);
        let x = text_area.x.saturating_add(*indent);
        match images.drawable(&image, InlineImages::thumb_size(), false) {
            Drawable::Ready(protocol) => {
                let size = protocol.size();
                if indent.saturating_add(size.width) > text_area.width {
                    label(
                        frame,
                        text_area,
                        x,
                        first_y,
                        "widen the window to see the image",
                        muted,
                    );
                } else if pixels_ok {
                    let top = row_idx as i32 - i32::from(*row);
                    let position = SignedPosition {
                        x: i16::try_from(*indent).unwrap_or(i16::MAX),
                        y: i16::try_from(top).unwrap_or(i16::MIN),
                    };
                    frame.render_widget(SlicedImage::new(&protocol, position), text_area);
                }
            }
            Drawable::Loading => label(frame, text_area, x, first_y, "loading image…", muted),
            Drawable::Failed(err) => label(
                frame,
                text_area,
                x,
                first_y,
                &format!("image unavailable · {err}"),
                muted,
            ),
        }
    }
}

/// Full-screen image viewer: the image fitted to the terminal, a metadata line and key
/// hints.
pub(crate) fn draw_image_viewer(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    viewer: &ImageViewerState,
) {
    let t = &state.theme;
    frame.render_widget(Clear, area);
    fill_surface(frame, area, t.bg);
    state.last_floating_modal_rect.set(area);
    let Some(image) = viewer.current() else {
        return;
    };
    if area.width < 8 || area.height < 4 {
        return;
    }

    let dims = state.images.dims(&image.key);
    let counter = format!(" {}/{} ", viewer.index + 1, viewer.images.len());
    let header = Line::from(vec![
        Span::styled(
            counter,
            Style::default()
                .fg(t.bg)
                .bg(t.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  {}", image_caption(image, dims)),
            Style::default().fg(t.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("   {}", state.images.mode.label()),
            Style::default().fg(t.text_muted),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(header),
        Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), 1),
    );
    let hints = "←/→ previous/next · o open in system viewer · s copy path · Esc close";
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            hints,
            Style::default().fg(t.text_muted),
        ))),
        Rect::new(
            area.x + 1,
            area.bottom().saturating_sub(1),
            area.width.saturating_sub(2),
            1,
        ),
    );

    let body = Rect::new(
        area.x + 1,
        area.y + 2,
        area.width.saturating_sub(2),
        area.height.saturating_sub(4),
    );
    if body.width == 0 || body.height == 0 {
        return;
    }
    let center = |text: &str, dy: u16, style: Style| {
        let w = unicode_width::UnicodeWidthStr::width(text) as u16;
        let x = body.x + body.width.saturating_sub(w) / 2;
        let y = body.y + (body.height / 2).saturating_add(dy).min(body.height - 1);
        (
            Rect::new(x, y, w.min(body.width), 1),
            Line::from(Span::styled(text.to_owned(), style)),
        )
    };
    let muted = Style::default().fg(t.text_muted);
    if !state.images.mode.draws_pixels() {
        for (dy, text) in [
            (
                0,
                "Image previews are off in this terminal ([tui] image_protocol).",
            ),
            (1, "Press o to open the image in the system viewer."),
        ] {
            let (rect, line) = center(text, dy, muted);
            frame.render_widget(Paragraph::new(line), rect);
        }
        return;
    }
    match state
        .images
        .drawable(image, Size::new(body.width, body.height), true)
    {
        Drawable::Ready(protocol) => {
            let size = protocol.size();
            let dx = body.width.saturating_sub(size.width) / 2;
            let dy = body.height.saturating_sub(size.height) / 2;
            state.last_floating_modal_rect.set(Rect::new(
                body.x + dx,
                body.y + dy,
                size.width.min(body.width),
                size.height.min(body.height),
            ));
            let position = SignedPosition {
                x: i16::try_from(dx).unwrap_or(0),
                y: i16::try_from(dy).unwrap_or(0),
            };
            frame.render_widget(SlicedImage::new(&protocol, position), body);
        }
        Drawable::Loading => {
            let (rect, line) = center("Loading image…", 0, muted);
            frame.render_widget(Paragraph::new(line), rect);
        }
        Drawable::Failed(err) => {
            for (dy, text) in [
                (0, format!("Image unavailable: {err}")),
                (1, "Press o to open it in the system viewer.".to_owned()),
            ] {
                let (rect, line) = center(&text, dy, muted);
                frame.render_widget(Paragraph::new(line), rect);
            }
        }
    }
}
