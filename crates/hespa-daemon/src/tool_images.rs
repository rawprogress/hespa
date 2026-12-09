//! Images returned inside engine tool results (MCP screenshots, `Read` of a PNG, …).
//!
//! Engines hand the raw base64 payload to the daemon in `EventPayload::ToolImage`. The
//! daemon decodes it under a size cap, accepts only sniffed raster formats (PNG, JPEG,
//! GIF, WebP; never SVG), stores the bytes under `<data_dir>/tool-images/<session_id>/`
//! and registers them as a deliverable. The base64 payload is dropped before the event
//! is persisted or broadcast.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use uuid::Uuid;

/// Directory under the daemon data dir that holds stored tool-result images.
pub const TOOL_IMAGES_DIR: &str = "tool-images";

/// Largest decoded tool image the daemon stores.
pub const MAX_TOOL_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// A decoded, validated tool image written to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredToolImage {
    /// Canonical path of the stored file.
    pub path: PathBuf,
    pub filename: String,
    pub mime_type: &'static str,
    pub size_bytes: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Detects a supported raster format from magic bytes: `(mime, extension)`.
pub fn sniff_image(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

fn be_u16(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
    ])))
}

fn le_u16(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
    ])))
}

fn le_u24(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
        *b.get(at + 2)?,
        0,
    ]))
}

/// Reads pixel dimensions from the image header, without decoding pixels.
pub fn image_dimensions(bytes: &[u8], mime: &str) -> Option<(u32, u32)> {
    match mime {
        "image/png" => {
            let w = bytes.get(16..20)?;
            let h = bytes.get(20..24)?;
            Some((
                u32::from_be_bytes([w[0], w[1], w[2], w[3]]),
                u32::from_be_bytes([h[0], h[1], h[2], h[3]]),
            ))
        }
        "image/gif" => Some((le_u16(bytes, 6)?, le_u16(bytes, 8)?)),
        "image/webp" => match bytes.get(12..16)? {
            b"VP8X" => Some((le_u24(bytes, 24)? + 1, le_u24(bytes, 27)? + 1)),
            b"VP8L" => {
                let b = bytes.get(21..25)?;
                let bits = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
            }
            b"VP8 " => Some((le_u16(bytes, 26)? & 0x3FFF, le_u16(bytes, 28)? & 0x3FFF)),
            _ => None,
        },
        "image/jpeg" => jpeg_dimensions(bytes),
        _ => None,
    }
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        // Standalone markers without a length.
        if marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            i += 2;
            continue;
        }
        let len = usize::try_from(be_u16(bytes, i + 2)?).ok()?;
        let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            return Some((be_u16(bytes, i + 7)?, be_u16(bytes, i + 5)?));
        }
        i += 2 + len;
    }
    None
}

/// Decodes, validates and stores one tool image. Errors are user-facing reasons.
pub fn store_tool_image(
    data_dir: &Path,
    session_id: Uuid,
    data_base64: &str,
) -> Result<StoredToolImage, String> {
    let encoded: String = data_base64
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    // Reject oversized payloads before decoding them.
    if encoded.len() / 4 * 3 > MAX_TOOL_IMAGE_BYTES + 3 {
        return Err(format!(
            "image exceeds the {} MiB limit",
            MAX_TOOL_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(|err| format!("invalid base64 image data ({err})"))?;
    if bytes.len() > MAX_TOOL_IMAGE_BYTES {
        return Err(format!(
            "image exceeds the {} MiB limit",
            MAX_TOOL_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let (mime_type, ext) =
        sniff_image(&bytes).ok_or_else(|| "unsupported image format".to_owned())?;
    let (width, height) = image_dimensions(&bytes, mime_type).unzip();

    let dir = data_dir.join(TOOL_IMAGES_DIR).join(session_id.to_string());
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("cannot create image directory ({err})"))?;
    let id = Uuid::new_v4().simple().to_string();
    let filename = format!("image-{}.{ext}", &id[..8]);
    let path = dir.join(format!("{id}.{ext}"));
    std::fs::write(&path, &bytes).map_err(|err| format!("cannot write image ({err})"))?;
    let path =
        std::fs::canonicalize(&path).map_err(|err| format!("cannot resolve image path ({err})"))?;

    Ok(StoredToolImage {
        path,
        filename,
        mime_type,
        size_bytes: bytes.len() as u64,
        width,
        height,
    })
}

/// Removes all stored tool images of a session (best effort).
pub fn remove_session_tool_images(data_dir: &Path, session_id: Uuid) {
    let dir = data_dir.join(TOOL_IMAGES_DIR).join(session_id.to_string());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAADCAIAAAA7ljmRAAAAEElEQVR4nGP4z8AARww4OQD1MQv1NXv7ggAAAABJRU5ErkJggg==";

    #[test]
    fn stores_png_with_dimensions_under_session_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let session = Uuid::new_v4();
        let stored = store_tool_image(tmp.path(), session, RED_PNG_B64).unwrap();
        assert_eq!(stored.mime_type, "image/png");
        assert_eq!((stored.width, stored.height), (Some(4), Some(3)));
        assert!(stored.filename.ends_with(".png"));
        let canon_root = std::fs::canonicalize(tmp.path()).unwrap();
        assert!(
            stored
                .path
                .starts_with(canon_root.join(TOOL_IMAGES_DIR).join(session.to_string()))
        );
        assert_eq!(
            std::fs::read(&stored.path).unwrap().len() as u64,
            stored.size_bytes
        );

        remove_session_tool_images(tmp.path(), session);
        assert!(!stored.path.exists());
    }

    #[test]
    fn rejects_non_images_svg_bad_base64_and_oversized_payloads() {
        let tmp = tempfile::tempdir().unwrap();
        let svg = base64::engine::general_purpose::STANDARD.encode(b"<svg xmlns='x'></svg>");
        assert!(store_tool_image(tmp.path(), Uuid::nil(), &svg).is_err());
        assert!(store_tool_image(tmp.path(), Uuid::nil(), "!!not base64!!").is_err());
        let huge = "A".repeat((MAX_TOOL_IMAGE_BYTES / 3 + 10) * 4);
        let err = store_tool_image(tmp.path(), Uuid::nil(), &huge).unwrap_err();
        assert!(err.contains("limit"));
    }

    #[test]
    fn reads_gif_jpeg_and_webp_dimensions() {
        let gif = b"GIF89a\x0a\x00\x05\x00rest";
        assert_eq!(image_dimensions(gif, "image/gif"), Some((10, 5)));

        // SOI, APP0 (len 4), SOF0 with height 7 and width 9.
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00,
            0x07, 0x00, 0x09, 0x03,
        ];
        assert_eq!(sniff_image(&jpeg).map(|m| m.0), Some("image/jpeg"));
        assert_eq!(image_dimensions(&jpeg, "image/jpeg"), Some((9, 7)));

        let mut webp = b"RIFF\x00\x00\x00\x00WEBPVP8X".to_vec();
        webp.extend_from_slice(&[0; 8]);
        webp.extend_from_slice(&[0x0F, 0x00, 0x00, 0x1F, 0x00, 0x00]);
        assert_eq!(image_dimensions(&webp, "image/webp"), Some((16, 32)));
    }
}
