use std::sync::Arc;

use chrono::Utc;
use hespa_proto::{
    Attachment, DeliverableFile, DeliverableKind, EventPayload, SessionEvent, TuiImageProtocol,
};
use image::{DynamicImage, RgbaImage};
use ratatui::layout::Size;
use ratatui_image::picker::{Picker, ProtocolType};
use uuid::Uuid;

use super::loader::{content_hash, source_url};
use super::*;

fn file(id: &str, name: &str, kind: DeliverableKind) -> DeliverableFile {
    DeliverableFile {
        id: id.to_owned(),
        path: format!("/data/deliverables/{name}"),
        filename: name.to_owned(),
        kind,
        mime_type: "image/png".to_owned(),
        size_bytes: 245_760,
    }
}

fn ev(seq: i64, session_id: Uuid, payload: EventPayload) -> SessionEvent {
    SessionEvent {
        seq,
        session_id,
        ts: Utc::now(),
        payload,
    }
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[test]
fn render_mode_prefers_detected_graphics_then_halfblocks_on_truecolor() {
    use ColorCaps::{Ansi256, TrueColor};
    let auto = TuiImageProtocol::Auto;
    let cases = [
        (
            auto,
            Some(ProtocolType::Kitty),
            Ansi256,
            RenderMode::Graphics(GraphicsKind::Kitty),
        ),
        (
            auto,
            Some(ProtocolType::Iterm2),
            TrueColor,
            RenderMode::Graphics(GraphicsKind::Iterm2),
        ),
        (
            auto,
            Some(ProtocolType::Sixel),
            Ansi256,
            RenderMode::Graphics(GraphicsKind::Sixel),
        ),
        (
            auto,
            Some(ProtocolType::Halfblocks),
            TrueColor,
            RenderMode::Halfblocks,
        ),
        (auto, None, TrueColor, RenderMode::Halfblocks),
        // Half blocks look broken without 24-bit color: metadata lines instead.
        (
            auto,
            Some(ProtocolType::Halfblocks),
            Ansi256,
            RenderMode::Placeholder,
        ),
        (auto, None, ColorCaps::Ansi16, RenderMode::Placeholder),
        // Forced settings win over detection and color depth.
        (
            TuiImageProtocol::Off,
            Some(ProtocolType::Kitty),
            TrueColor,
            RenderMode::Placeholder,
        ),
        (
            TuiImageProtocol::Halfblocks,
            None,
            Ansi256,
            RenderMode::Halfblocks,
        ),
        (
            TuiImageProtocol::Sixel,
            None,
            Ansi256,
            RenderMode::Graphics(GraphicsKind::Sixel),
        ),
        (
            TuiImageProtocol::Kitty,
            Some(ProtocolType::Iterm2),
            TrueColor,
            RenderMode::Graphics(GraphicsKind::Kitty),
        ),
        (
            TuiImageProtocol::Iterm2,
            None,
            TrueColor,
            RenderMode::Graphics(GraphicsKind::Iterm2),
        ),
    ];
    for (setting, detected, caps, expected) in cases {
        assert_eq!(
            select_render_mode(setting, detected, caps),
            expected,
            "{setting:?} / {detected:?} / {caps:?}"
        );
    }
    assert!(!RenderMode::Placeholder.draws_pixels());
    assert!(RenderMode::Halfblocks.draws_pixels());
}

#[test]
fn off_and_forced_halfblocks_never_query_the_terminal() {
    let (picker, mode) = detect_picker(TuiImageProtocol::Off, ColorCaps::TrueColor);
    assert!(picker.is_none());
    assert_eq!(mode, RenderMode::Placeholder);
    let (picker, mode) = detect_picker(TuiImageProtocol::Halfblocks, ColorCaps::Ansi16);
    assert_eq!(mode, RenderMode::Halfblocks);
    assert_eq!(
        picker.map(|p| p.protocol_type()),
        Some(ProtocolType::Halfblocks)
    );
}

#[test]
fn caption_shows_known_dimensions_and_size_only() {
    let mut image = ImageRef::from_deliverable(
        &file("a", "shot.png", DeliverableKind::Image),
        Some(1280),
        Some(720),
    );
    assert_eq!(
        image_caption(&image, None),
        "🖼 shot.png · 1280×720 · 240.0 KB"
    );
    image.width = None;
    image.height = None;
    assert_eq!(image_caption(&image, None), "🖼 shot.png · 240.0 KB");
    assert_eq!(
        image_caption(&image, Some((64, 32))),
        "🖼 shot.png · 64×32 · 240.0 KB"
    );
    image.size_bytes = 0;
    assert_eq!(image_caption(&image, None), "🖼 shot.png");
}

#[test]
fn thread_images_lists_attachments_tool_images_and_image_deliverables_in_order() {
    let sid = Uuid::new_v4();
    let shot = file("shot", "shot.png", DeliverableKind::Image);
    let events = vec![
        ev(
            1,
            sid,
            EventPayload::UserMessage {
                delivery_id: Uuid::new_v4(),
                text: "see".to_owned(),
                attachments: vec![
                    Attachment::from_path("/tmp/brief.pdf", 10),
                    Attachment::from_path("/tmp/photo.jpg", 10),
                ],
                steered: false,
                origin: None,
            },
        ),
        ev(
            2,
            sid,
            EventPayload::SubagentActivity {
                parent_tool_use_id: "toolu_agent".to_owned(),
                event: Box::new(EventPayload::ToolImage {
                    tool_use_id: "toolu_sub".to_owned(),
                    media_type: "image/png".to_owned(),
                    width: Some(10),
                    height: Some(20),
                    size_bytes: 1,
                    file: Some(shot.clone()),
                    data_base64: None,
                }),
            },
        ),
        ev(
            3,
            sid,
            EventPayload::Deliverables {
                files: vec![
                    file("doc", "report.pdf", DeliverableKind::Document),
                    file("chart", "chart.png", DeliverableKind::Image),
                    // Already listed: shown once.
                    shot,
                ],
            },
        ),
    ];
    let images = thread_images(sid, &events);
    let keys: Vec<&str> = images.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, [format!("a:{sid}:1:1").as_str(), "d:shot", "d:chart"]);
    assert_eq!(images[0].filename, "photo.jpg");
    assert_eq!(
        images[0].source,
        ImageSource::Attachment {
            session_id: sid,
            seq: 1,
            index: 1,
            path: "/tmp/photo.jpg".to_owned()
        }
    );
    assert_eq!((images[1].width, images[1].height), (Some(10), Some(20)));
}

#[test]
fn viewer_opens_at_key_or_newest_and_wraps_both_ways() {
    let images: Vec<ImageRef> = ["a", "b", "c"]
        .iter()
        .map(|id| {
            ImageRef::from_deliverable(&file(id, "x.png", DeliverableKind::Image), None, None)
        })
        .collect();
    assert!(ImageViewerState::open(Vec::new(), None).is_none());
    let mut viewer = ImageViewerState::open(images.clone(), Some("d:b")).unwrap();
    assert_eq!(viewer.index, 1);
    viewer.step(true);
    viewer.step(true);
    assert_eq!(viewer.current().map(|i| i.key.as_str()), Some("d:a"));
    viewer.step(false);
    assert_eq!(viewer.index, 2);
    let viewer = ImageViewerState::open(images, Some("d:unknown")).unwrap();
    assert_eq!(
        viewer.index, 2,
        "unknown key falls back to the newest image"
    );
}

#[test]
fn daemon_urls_from_ws_url() {
    assert_eq!(
        http_base_from_ws_url("ws://127.0.0.1:7420/ws").as_deref(),
        Some("http://127.0.0.1:7420")
    );
    assert_eq!(
        http_base_from_ws_url("wss://studio.example.ts.net/ws?x=1").as_deref(),
        Some("https://studio.example.ts.net")
    );
    assert_eq!(http_base_from_ws_url("ftp://host/ws"), None);
    assert_eq!(http_base_from_ws_url("ws:///ws"), None);

    let local = FetchConfig::for_daemon("ws://localhost:7420/ws", false);
    assert!(local.local_files);
    assert!(FetchConfig::for_daemon("ws://[::1]:7420/ws", false).local_files);
    assert!(FetchConfig::for_daemon("ws://127.0.0.1:7420/ws", false).local_files);
    let remote = FetchConfig::for_daemon("ws://100.64.0.7:7420/ws", false);
    assert!(
        !remote.local_files,
        "remote daemons are fetched over HTTP only"
    );
    let demo = FetchConfig::for_daemon("ws://127.0.0.1:7420/ws", true);
    assert!(demo.demo && !demo.local_files && demo.http_base.is_none());

    let sid = Uuid::nil();
    assert_eq!(
        source_url(
            "http://h:1",
            &ImageSource::Deliverable {
                id: "a b/../c".to_owned(),
                path: String::new()
            }
        ),
        "http://h:1/deliverables/a%20b%2F..%2Fc"
    );
    assert_eq!(
        source_url(
            "http://h:1",
            &ImageSource::Attachment {
                session_id: sid,
                seq: 7,
                index: 2,
                path: String::new()
            }
        ),
        format!("http://h:1/attachments/{sid}/7/2")
    );
}

#[test]
fn decode_accepts_raster_formats_refuses_others_and_caps_the_long_edge() {
    let (img, w, h) = decode_image(demo_asset("auth-flow.png").unwrap()).unwrap();
    assert_eq!((w, h), (260, 140));
    assert_eq!((img.width(), img.height()), (260, 140));

    assert!(decode_image(b"%PDF-1.7 not an image").is_err());
    assert!(decode_image(b"\x89PNG\r\n\x1a\ntruncated").is_err());

    let (img, w, h) = decode_image(&png_bytes(MASTER_MAX_EDGE * 2, 64)).unwrap();
    assert_eq!(
        (w, h),
        (MASTER_MAX_EDGE * 2, 64),
        "original size is reported"
    );
    assert_eq!(img.width(), MASTER_MAX_EDGE);
    assert_eq!(img.height(), 32);
}

#[test]
fn demo_assets_resolve_by_basename_only() {
    assert!(demo_asset("/tmp/hespa-demo/image-1a2b3c4d.png").is_some());
    assert!(demo_asset("auth-flow.png").is_some());
    assert!(demo_asset("/etc/passwd").is_none());
}

#[test]
fn master_cache_evicts_least_recently_used_over_budget() {
    let img = |w: u32| Arc::new(DynamicImage::ImageRgba8(RgbaImage::new(w, 1)));
    let mut cache = MasterCache::default();
    // 100 px × 4 bytes each; budget fits two.
    cache.insert(1, img(100), 800);
    cache.insert(2, img(100), 800);
    assert!(cache.get(1).is_some(), "touch 1 so 2 becomes the oldest");
    cache.insert(3, img(100), 800);
    assert!(cache.images.contains_key(&1));
    assert!(!cache.images.contains_key(&2));
    assert!(cache.images.contains_key(&3));
    assert_eq!(cache.bytes, 800);
    // A single image over budget is still kept (the newest one).
    cache.insert(4, img(1000), 800);
    assert_eq!(cache.images.len(), 1);
    assert!(cache.images.contains_key(&4));
}

#[test]
fn encoding_cache_keeps_at_most_cap_entries() {
    let mut cache = EncodingCache::default();
    for i in 0..5u64 {
        cache.insert((i, 1, 1, false), Encoding::Pending, 3);
    }
    assert_eq!(cache.slots.len(), 3);
    assert!(!cache.slots.contains_key(&(0, 1, 1, false)));
    assert!(cache.slots.contains_key(&(4, 1, 1, false)));
}

#[test]
fn drawable_queues_one_load_and_serves_the_encoding_once_ready() {
    let mut images = InlineImages::default();
    let image = ImageRef::from_deliverable(
        &file("demo", "auth-flow.png", DeliverableKind::Image),
        None,
        None,
    );
    // Not initialized: nothing is drawn or fetched.
    assert!(matches!(
        images.drawable(&image, InlineImages::thumb_size(), false),
        Drawable::Failed(_)
    ));
    assert!(images.wanted_load_keys().is_empty());
    assert!(!images.thumbnails_enabled());

    images.init_for_tests(Picker::halfblocks(), RenderMode::Halfblocks);
    assert!(images.thumbnails_enabled());
    for _ in 0..3 {
        assert!(matches!(
            images.drawable(&image, InlineImages::thumb_size(), false),
            Drawable::Loading
        ));
    }
    assert_eq!(
        images.wanted_load_keys(),
        ["d:demo"],
        "requested once while loading"
    );

    let rev = images.rev();
    let bytes = demo_asset("auth-flow.png").unwrap();
    images.load_now(&image, bytes, &[(InlineImages::thumb_size(), false)]);
    assert_ne!(images.rev(), rev);
    assert_eq!(images.dims("d:demo"), Some((260, 140)));
    let Drawable::Ready(protocol) = images.drawable(&image, InlineImages::thumb_size(), false)
    else {
        panic!("thumbnail should be ready");
    };
    let size = protocol.size();
    assert_eq!(size.height, THUMB_ROWS);
    assert!(size.width <= THUMB_MAX_COLS && size.width > 0);
    assert!(matches!(
        images.load_state("d:demo"),
        Some(LoadState::Ready { hash, .. }) if hash == content_hash(bytes)
    ));

    // A size not encoded yet is queued as an encode, not a reload.
    assert!(matches!(
        images.drawable(&image, Size::new(80, 30), true),
        Drawable::Loading
    ));
    assert_eq!(images.wanted_load_keys(), ["d:demo"]);

    let broken =
        ImageRef::from_deliverable(&file("bad", "bad.png", DeliverableKind::Image), None, None);
    images.load_now(&broken, b"not an image", &[]);
    assert!(matches!(
        images.drawable(&broken, InlineImages::thumb_size(), false),
        Drawable::Failed(_)
    ));

    images.inline = false;
    assert!(!images.thumbnails_enabled(), "[tui] inline_images = false");
}
