//! Background image work: fetching bytes (local file, daemon HTTP or embedded demo asset),
//! decoding with size limits, and encoding for the terminal's graphics protocol.

use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use hespa_proto::{MAX_INLINE_IMAGE_BYTES, sniff_raster_image};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use ratatui::layout::Size;
use ratatui_image::picker::Picker;
use ratatui_image::sliced::SlicedProtocol;
use ratatui_image::{FilterType, Resize};

use super::{ImageSource, Job, JobResult, MASTER_MAX_EDGE};

/// Largest decoded image accepted, per side.
const MAX_DECODE_EDGE: u32 = 16_384;
/// Memory the decoder may allocate for one image.
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
/// How long one HTTP image fetch may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);

/// Demo-mode images (generated for Hespa, no third-party content).
const DEMO_ASSETS: &[(&str, &[u8])] = &[
    (
        "image-1a2b3c4d.png",
        include_bytes!("../../assets/demo/image-1a2b3c4d.png"),
    ),
    (
        "auth-flow.png",
        include_bytes!("../../assets/demo/auth-flow.png"),
    ),
];

/// Bytes of the demo image named like the basename of `path`.
pub fn demo_asset(path: &str) -> Option<&'static [u8]> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    DEMO_ASSETS
        .iter()
        .find(|(asset, _)| *asset == name)
        .map(|(_, bytes)| *bytes)
}

/// How images are fetched.
#[derive(Debug, Clone)]
pub struct FetchConfig {
    /// `http(s)://host:port` of the daemon (no trailing slash); `None` in demo mode.
    pub http_base: Option<String>,
    /// Read daemon paths directly first (the daemon runs on this machine).
    pub local_files: bool,
    /// Serve images from the embedded demo assets only.
    pub demo: bool,
    /// Bearer token for non-loopback daemons (`HESPA_AUTH_TOKEN`).
    pub auth_token: Option<String>,
    /// Shared HTTP client (`None` when it could not be built or is not needed).
    pub client: Option<reqwest::Client>,
}

impl FetchConfig {
    /// Fetch settings for a TUI connected to `ws_url`.
    pub fn for_daemon(ws_url: &str, demo: bool) -> Self {
        let http_base = http_base_from_ws_url(ws_url);
        let local_files = http_base.as_deref().is_some_and(is_loopback_base);
        let auth_token = std::env::var("HESPA_AUTH_TOKEN")
            .ok()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        let client = if demo {
            None
        } else {
            reqwest::Client::builder()
                .timeout(FETCH_TIMEOUT)
                .build()
                .ok()
        };
        Self {
            http_base: if demo { None } else { http_base },
            local_files: local_files && !demo,
            demo,
            auth_token,
            client,
        }
    }
}

/// `ws://127.0.0.1:7420/ws` → `http://127.0.0.1:7420` (`wss` → `https`).
pub fn http_base_from_ws_url(ws_url: &str) -> Option<String> {
    let (scheme, rest) = ws_url.trim().split_once("://")?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "ws" | "http" => "http",
        "wss" | "https" => "https",
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{authority}"))
}

/// `true` for `http(s)://localhost…`, `127.x.x.x` and `[::1]` bases.
fn is_loopback_base(base: &str) -> bool {
    let Some((_, authority)) = base.split_once("://") else {
        return false;
    };
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, _)| h)
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Percent-encodes a URL path segment.
fn encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Daemon URL serving `source`.
pub(super) fn source_url(base: &str, source: &ImageSource) -> String {
    match source {
        ImageSource::Deliverable { id, .. } => {
            format!("{base}/deliverables/{}", encode_segment(id))
        }
        ImageSource::Attachment {
            session_id,
            seq,
            index,
            ..
        } => format!("{base}/attachments/{session_id}/{seq}/{index}"),
    }
}

/// Stable content hash (decoded images and encodings are cached by it).
pub(super) fn content_hash(bytes: &[u8]) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Decodes a PNG, JPEG, GIF (first frame) or WebP, refusing anything else, larger than
/// [`MAX_DECODE_EDGE`] per side or needing more than [`MAX_DECODE_ALLOC`]. Returns the image
/// scaled down to at most [`MASTER_MAX_EDGE`] on its longer side and the original size.
pub fn decode_image(bytes: &[u8]) -> Result<(DynamicImage, u32, u32), String> {
    let format = match sniff_raster_image(bytes) {
        Some("image/png") => ImageFormat::Png,
        Some("image/jpeg") => ImageFormat::Jpeg,
        Some("image/gif") => ImageFormat::Gif,
        Some("image/webp") => ImageFormat::WebP,
        _ => return Err("not a PNG, JPEG, GIF or WebP image".to_owned()),
    };
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let image = reader.decode().map_err(|e| e.to_string())?;
    let (width, height) = (image.width(), image.height());
    let image = if width.max(height) > MASTER_MAX_EDGE {
        image.resize(
            MASTER_MAX_EDGE,
            MASTER_MAX_EDGE,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    Ok((image, width, height))
}

/// Encodes `image` fitted into `size` cells for the picker's protocol: shrunk to fit, and
/// with `upscale` also enlarged to fill (the viewer).
pub(super) fn encode(
    picker: &Picker,
    image: DynamicImage,
    size: Size,
    upscale: bool,
) -> Result<SlicedProtocol, String> {
    let filter = Some(FilterType::Triangle);
    let resize = if upscale {
        Resize::Scale(filter)
    } else {
        Resize::Fit(filter)
    };
    SlicedProtocol::new_with_resize(picker, image, size, resize).map_err(|e| e.to_string())
}

/// Reads a regular file of at most [`MAX_INLINE_IMAGE_BYTES`].
fn read_local(path: &str) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_INLINE_IMAGE_BYTES {
        return Err(std::io::Error::other("not a regular file of inline size"));
    }
    let mut buf = Vec::new();
    file.take(MAX_INLINE_IMAGE_BYTES).read_to_end(&mut buf)?;
    Ok(buf)
}

async fn fetch_http(cfg: &FetchConfig, url: &str) -> Result<Vec<u8>, String> {
    let Some(client) = cfg.client.as_ref() else {
        return Err("no HTTP client".to_owned());
    };
    let mut req = client.get(url);
    if let Some(token) = &cfg.auth_token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("daemon answered {}", resp.status()));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_INLINE_IMAGE_BYTES)
    {
        return Err("image too large".to_owned());
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_INLINE_IMAGE_BYTES {
        return Err("image too large".to_owned());
    }
    Ok(bytes.to_vec())
}

/// Bytes of `source`: the demo asset, the local file (daemon on this machine) or the
/// daemon's HTTP endpoint.
pub(super) async fn fetch_bytes(
    cfg: &FetchConfig,
    source: &ImageSource,
) -> Result<Vec<u8>, String> {
    if cfg.demo {
        return demo_asset(source.path())
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "demo image not found".to_owned());
    }
    if cfg.local_files {
        let path = source.path().to_owned();
        if let Ok(Ok(bytes)) = tokio::task::spawn_blocking(move || read_local(&path)).await {
            return Ok(bytes);
        }
    }
    let Some(base) = cfg.http_base.as_deref() else {
        return Err("image not available".to_owned());
    };
    fetch_http(cfg, &source_url(base, source)).await
}

/// Runs one background job.
pub(super) async fn run_job(cfg: &FetchConfig, picker: Picker, job: Job) -> JobResult {
    match job {
        Job::Load { key, source } => {
            let bytes = match fetch_bytes(cfg, &source).await {
                Ok(bytes) => bytes,
                Err(error) => return JobResult::LoadFailed { key, error },
            };
            let decoded = tokio::task::spawn_blocking(move || {
                let hash = content_hash(&bytes);
                decode_image(&bytes).map(|(image, w, h)| (hash, image, w, h))
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            match decoded {
                Ok((hash, image, width, height)) => JobResult::Loaded {
                    key,
                    hash,
                    image: Arc::new(image),
                    width,
                    height,
                },
                Err(error) => JobResult::LoadFailed { key, error },
            }
        }
        Job::Encode {
            hash,
            image,
            size,
            upscale,
        } => {
            let key = (hash, size.width, size.height, upscale);
            let encoded = tokio::task::spawn_blocking(move || {
                encode(&picker, (*image).clone(), size, upscale)
            })
            .await;
            match encoded {
                Ok(Ok(protocol)) => JobResult::Encoded {
                    key,
                    protocol: Box::new(protocol),
                },
                _ => JobResult::EncodeFailed { key },
            }
        }
    }
}
