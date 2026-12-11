//! Embedded Mobile/Desktop Web PWA served straight from the single Hespa binary over Tailscale.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use axum::Extension;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, RawQuery};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use hespa_proto::Attachment;
use serde_json::json;
use uuid::Uuid;

/// Embedded semantic HTML shell (`index.html`).
pub const INDEX_HTML: &str = include_str!("../assets/index.html");

/// Embedded dark neutral design system stylesheet (`app.css`).
pub const APP_CSS: &str = include_str!("../assets/app.css");

/// Embedded Hespa v5 WebSocket client application (`app.js`).
pub const APP_JS: &str = include_str!("../assets/app.js");

// `CHUNKS`: lazily loaded views/dialogs and vendor code (`assets/chunks/*.js`), generated
// by `build.rs` from the files `vite build` wrote.
include!(concat!(env!("OUT_DIR"), "/chunks.rs"));

/// Embedded Progressive Web App manifest (`manifest.webmanifest`).
pub const MANIFEST_JSON: &str = include_str!("../assets/manifest.webmanifest");

/// Embedded lightweight Service Worker (`sw.js`) for fast shell reloads & PWA installability.
pub const SW_JS: &str = include_str!("../assets/sw.js");

/// Embedded PNG app icons (`/icons/<name>`): home-screen, maskable, Apple touch and the
/// monochrome notification badge.
pub const ICONS: &[(&str, &[u8])] = &[
    (
        "icon-192.png",
        include_bytes!("../assets/icons/icon-192.png"),
    ),
    (
        "icon-512.png",
        include_bytes!("../assets/icons/icon-512.png"),
    ),
    (
        "icon-maskable-512.png",
        include_bytes!("../assets/icons/icon-maskable-512.png"),
    ),
    (
        "apple-touch-icon.png",
        include_bytes!("../assets/icons/apple-touch-icon.png"),
    ),
    (
        "badge-96.png",
        include_bytes!("../assets/icons/badge-96.png"),
    ),
    (
        "favicon-32.png",
        include_bytes!("../assets/icons/favicon-32.png"),
    ),
];

/// Maximum allowed size for an uploaded media or document attachment (50 MiB).
pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;

/// Maximum age for temporary uploaded files before TTL cleanup (24 hours).
pub const UPLOAD_TTL_SECS: u64 = 24 * 60 * 60;

/// Maximum cumulative size of the `hespa-uploads` temp directory (512 MiB).
pub const MAX_UPLOAD_DIR_BYTES: u64 = 512 * 1024 * 1024;

const INDEX_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' ws: wss:; font-src 'self' data:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'; form-action 'self'";

/// Builds an Axum [`Router`] serving the embedded Hespa Web PWA assets and upload endpoint.
///
/// Generic over router state `S` so `hespa-daemon` or `hespa-cli` can call
/// `.merge(hespa_web::web_router())` directly without state adapters.
pub fn web_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let mut router = Router::new()
        .route("/", get(index_handler))
        .route("/app.css", get(css_handler))
        .route("/app.js", get(js_handler))
        .route("/manifest.webmanifest", get(manifest_handler))
        .route("/sw.js", get(sw_handler))
        .route("/chunks/{name}", get(chunk_handler))
        .route("/icons/{name}", get(icon_handler))
        .route(
            "/upload",
            post(upload_handler).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        // Client-side routes (see `frontend/src/lib/router.ts`): reloads and deep links get
        // the app shell, which then renders the view for the URL.
        .route("/b/{*rest}", get(index_handler))
        .route("/room/{id}", get(index_handler));
    for path in client_view_routes() {
        router = router.route(&path, get(index_handler));
    }
    router
}

/// Client route table shared with the Web PWA (`frontend/src/lib/routes.json`): workspace
/// views (`views`: view id → path segment) and overlays.
const CLIENT_ROUTES_JSON: &str = include_str!("../frontend/src/lib/routes.json");

#[derive(serde::Deserialize)]
struct ClientRoutes {
    views: std::collections::BTreeMap<String, String>,
    overlays: Vec<String>,
}

/// Single-segment client routes of the Web PWA (workspace views and overlays), e.g.
/// `/kanban`. Read from `routes.json`, the same file the frontend router uses; none of them
/// may collide with a daemon route.
pub fn client_view_routes() -> Vec<String> {
    match serde_json::from_str::<ClientRoutes>(CLIENT_ROUTES_JSON) {
        Ok(routes) => routes
            .views
            .into_values()
            .chain(routes.overlays)
            .map(|segment| format!("/{}", segment.trim_matches('/')))
            .collect(),
        Err(err) => {
            tracing::warn!(error = %err, "invalid embedded Web PWA route table");
            Vec::new()
        }
    }
}

/// Validates a Web PWA session cookie (`hespa_session`) for a request; supplied by the
/// daemon, which owns the session store.
pub type SessionCheck = std::sync::Arc<dyn Fn(&HeaderMap) -> bool + Send + Sync>;

#[derive(Clone)]
struct SessionCheckLayer(SessionCheck);

/// Like [`web_router`], but the upload endpoint also accepts a signed-in Web PWA device
/// (its `hespa_session` cookie validated by `check`) in place of the daemon token.
pub fn web_router_with_session_check<S>(check: SessionCheck) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    web_router().layer(Extension(SessionCheckLayer(check)))
}

fn compute_strong_etag(bytes: &[u8]) -> String {
    // Deterministic 128-bit FNV-1a digest over embedded static bytes (strong quoted ETag).
    const FNV_OFFSET_128: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const FNV_PRIME_128: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = FNV_OFFSET_128;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(FNV_PRIME_128);
    }
    format!("\"{hash:032x}\"")
}

fn css_etag() -> &'static str {
    static ETAG: OnceLock<String> = OnceLock::new();
    ETAG.get_or_init(|| compute_strong_etag(APP_CSS.as_bytes()))
}

fn js_etag() -> &'static str {
    static ETAG: OnceLock<String> = OnceLock::new();
    ETAG.get_or_init(|| compute_strong_etag(APP_JS.as_bytes()))
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    raw.split(',').any(|candidate| {
        let trimmed = candidate.trim();
        let stripped = trimmed.strip_prefix("W/").unwrap_or(trimmed);
        trimmed == "*" || stripped == etag
    })
}

fn static_asset_response(
    headers: &HeaderMap,
    content_type: &'static str,
    etag: &'static str,
    body: &'static str,
) -> Response {
    let mut resp_headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(etag) {
        resp_headers.insert(header::ETAG, val);
    }
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=0, must-revalidate"),
    );
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));

    if if_none_match_matches(headers, etag) {
        return (StatusCode::NOT_MODIFIED, resp_headers).into_response();
    }

    resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    (StatusCode::OK, resp_headers, body).into_response()
}

async fn index_handler() -> impl IntoResponse {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::CONTENT_SECURITY_POLICY, INDEX_CSP),
        ],
        INDEX_HTML,
    )
}

async fn css_handler(headers: HeaderMap) -> Response {
    static_asset_response(&headers, "text/css; charset=utf-8", css_etag(), APP_CSS)
}

async fn js_handler(headers: HeaderMap) -> Response {
    static_asset_response(
        &headers,
        "application/javascript; charset=utf-8",
        js_etag(),
        APP_JS,
    )
}

async fn manifest_handler() -> impl IntoResponse {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/manifest+json"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
        ],
        MANIFEST_JSON,
    )
}

fn icon_etags() -> &'static [String] {
    static ETAGS: OnceLock<Vec<String>> = OnceLock::new();
    ETAGS.get_or_init(|| {
        ICONS
            .iter()
            .map(|(_, bytes)| compute_strong_etag(bytes))
            .collect()
    })
}

async fn icon_handler(
    axum::extract::Path(name): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(idx) = ICONS.iter().position(|(n, _)| *n == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let bytes = ICONS[idx].1;
    let Some(etag) = icon_etags().get(idx) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp_headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(etag) {
        resp_headers.insert(header::ETAG, val);
    }
    // Icons change only with a new binary; revalidate daily via the ETag.
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if if_none_match_matches(&headers, etag) {
        return (StatusCode::NOT_MODIFIED, resp_headers).into_response();
    }
    resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    (StatusCode::OK, resp_headers, bytes).into_response()
}

fn chunk_etags() -> &'static [String] {
    static ETAGS: OnceLock<Vec<String>> = OnceLock::new();
    ETAGS.get_or_init(|| {
        CHUNKS
            .iter()
            .map(|(_, body)| compute_strong_etag(body.as_bytes()))
            .collect()
    })
}

/// `/chunks/<name>`: content-hashed JS chunks. A name never changes its content, so they
/// are cached for a year (`immutable`); a new build references new names.
async fn chunk_handler(
    axum::extract::Path(name): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(idx) = CHUNKS.iter().position(|(n, _)| *n == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = CHUNKS[idx].1;
    let Some(etag) = chunk_etags().get(idx) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut resp_headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(etag) {
        resp_headers.insert(header::ETAG, val);
    }
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if if_none_match_matches(&headers, etag) {
        return (StatusCode::NOT_MODIFIED, resp_headers).into_response();
    }
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/javascript; charset=utf-8"),
    );
    (StatusCode::OK, resp_headers, body).into_response()
}

/// The service worker with the current chunk list prepended (`PRECACHE_CHUNKS`), so a
/// build with new chunks also changes `sw.js` and the browser installs the new worker,
/// which precaches them for offline use.
fn sw_body() -> &'static str {
    static BODY: OnceLock<String> = OnceLock::new();
    BODY.get_or_init(|| {
        let urls: Vec<String> = CHUNKS
            .iter()
            .map(|(name, _)| format!("/chunks/{name}"))
            .collect();
        let list = serde_json::to_string(&urls).unwrap_or_else(|_| "[]".to_owned());
        format!("const PRECACHE_CHUNKS = {list};\n{SW_JS}")
    })
}

async fn sw_handler() -> impl IntoResponse {
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::HeaderName::from_static("service-worker-allowed"),
                "/",
            ),
        ],
        sw_body(),
    )
}

/// Splits a `Host` header or origin authority into host and optional port. Anything
/// that is not a plain `host[:port]` / `[v6][:port]` (userinfo, path, query, fragment,
/// whitespace, unbracketed IPv6) is rejected so it can never pass as a loopback host.
fn parse_authority(authority: &str) -> Option<(&str, Option<u16>)> {
    let trimmed = authority.trim();
    if trimmed.is_empty()
        || trimmed.contains(['/', '?', '#', '@'])
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if host.is_empty() || host.contains(['[', ']']) {
            return None;
        }
        if after.is_empty() {
            return Some((host, None));
        }
        let port = after.strip_prefix(':')?.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    let (host, port) = match trimmed.split_once(':') {
        Some((host, port_str)) => (host, Some(port_str.parse::<u16>().ok()?)),
        None => (trimmed, None),
    };
    if host.is_empty() || host.contains(['[', ']']) {
        return None;
    }
    Some((host, port))
}

fn parse_origin(origin: &str) -> Option<(&str, Option<u16>, u16)> {
    let trimmed = origin.trim();
    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("http://") {
        (80u16, r)
    } else {
        let r = trimmed.strip_prefix("https://")?;
        (443u16, r)
    };
    let authority = rest.split('/').next()?;
    let (host, port) = parse_authority(authority)?;
    Some((host, port, default_port))
}

fn is_loopback_host(host: &str) -> bool {
    let lower = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    lower == "localhost" || lower == "127.0.0.1" || lower == "::1" || lower.ends_with(".localhost")
}

fn validate_upload_origin(headers: &HeaderMap) -> Result<(), &'static str> {
    let Some(origin_val) = headers.get(header::ORIGIN) else {
        return Ok(());
    };
    let Ok(origin_str) = origin_val.to_str() else {
        return Err("Invalid Origin header");
    };
    let Some((origin_host, origin_port, default_port)) = parse_origin(origin_str) else {
        return Err("Cross-origin upload rejected");
    };

    if let Some(host_str) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let Some((req_host, req_port)) = parse_authority(host_str) else {
            return Err("Invalid Host header");
        };
        let eff_origin_port = origin_port.unwrap_or(default_port);
        let eff_req_port = req_port.unwrap_or(default_port);

        if origin_host.eq_ignore_ascii_case(req_host) && eff_origin_port == eff_req_port {
            return Ok(());
        }
        if is_loopback_host(origin_host)
            && is_loopback_host(req_host)
            && eff_origin_port == eff_req_port
        {
            return Ok(());
        }
        return Err("Cross-origin upload rejected");
    }

    if is_loopback_host(origin_host) {
        Ok(())
    } else {
        Err("Cross-origin upload rejected")
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_client_token(headers: &HeaderMap, raw_query: Option<&str>) -> Option<String> {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(auth.to_owned());
    }

    if let Some(q) = raw_query {
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("token=") {
                let decoded = percent_decode_utf8(val);
                let tok = decoded.trim();
                if !tok.is_empty() {
                    return Some(tok.to_owned());
                }
            }
        }
    }

    None
}

fn default_auth_token_path() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("HESPA_DATA_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("auth.token"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("hespa")
                .join("auth.token"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            let p = PathBuf::from(xdg);
            if !p.as_os_str().is_empty() {
                return Some(p.join("hespa").join("auth.token"));
            }
        }
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("hespa")
                .join("auth.token"),
        )
    }
}

fn read_disk_auth_token() -> Option<String> {
    let path = default_auth_token_path()?;
    let contents = std::fs::read_to_string(path).ok()?;
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn is_non_loopback_request(headers: &HeaderMap) -> bool {
    if headers.contains_key("x-forwarded-for") || headers.contains_key("forwarded") {
        return true;
    }
    let Some(host_str) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some((host, _)) = parse_authority(host_str) else {
        return true;
    };
    !is_loopback_host(host)
}

fn verify_upload_auth_with(
    headers: &HeaderMap,
    raw_query: Option<&str>,
    env_token: Option<&str>,
    disk_token: Option<&str>,
    session_check: Option<&SessionCheck>,
) -> Result<(), &'static str> {
    let env_tok = env_token.map(str::trim).filter(|s| !s.is_empty());
    let non_loopback = is_non_loopback_request(headers);

    let required_token = if let Some(tok) = env_tok {
        Some(tok)
    } else if non_loopback {
        let Some(tok) = disk_token.map(str::trim).filter(|s| !s.is_empty()) else {
            return Err("Daemon auth token required for non-loopback upload");
        };
        Some(tok)
    } else {
        None
    };

    let Some(expected) = required_token else {
        return Ok(());
    };

    // A signed-in Web PWA device presents its `hespa_session` cookie instead of the token.
    if session_check.is_some_and(|check| check(headers)) {
        return Ok(());
    }

    let Some(supplied) = extract_client_token(headers, raw_query) else {
        return Err("Missing daemon auth token");
    };

    if constant_time_eq(supplied.as_bytes(), expected.as_bytes()) {
        Ok(())
    } else {
        Err("Invalid daemon auth token")
    }
}

fn verify_upload_auth(
    headers: &HeaderMap,
    raw_query: Option<&str>,
    session_check: Option<&SessionCheck>,
) -> Result<(), &'static str> {
    let env_token = std::env::var("HESPA_AUTH_TOKEN").ok();
    let disk_token = if env_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
        && is_non_loopback_request(headers)
    {
        read_disk_auth_token()
    } else {
        None
    };
    verify_upload_auth_with(
        headers,
        raw_query,
        env_token.as_deref(),
        disk_token.as_deref(),
        session_check,
    )
}

async fn prune_upload_dir(dir: &Path, max_age: Duration, max_total_bytes: u64) {
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else {
        return;
    };
    let now = SystemTime::now();
    let mut survivors: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    let mut total_bytes: u64 = 0;

    while let Ok(Some(entry)) = rd.next_entry().await {
        let path = entry.path();
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let expired = now
            .duration_since(modified)
            .map(|age| age > max_age)
            .unwrap_or(false);
        if expired {
            let _ = tokio::fs::remove_file(&path).await;
        } else {
            let len = meta.len();
            total_bytes = total_bytes.saturating_add(len);
            survivors.push((path, modified, len));
        }
    }

    if total_bytes > max_total_bytes {
        survivors.sort_by_key(|(_, modified, _)| *modified);
        for (path, _, len) in survivors {
            if total_bytes <= max_total_bytes {
                break;
            }
            if tokio::fs::remove_file(&path).await.is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
            }
        }
    }
}

fn detect_raster_magic(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(("image/png", "png"));
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(("image/jpeg", "jpg"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    None
}

fn ext_for_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/svg+xml" => Some("svg"),
        "application/pdf" => Some("pdf"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some("docx"),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some("xlsx"),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => Some("pptx"),
        "text/plain" => Some("txt"),
        "text/markdown" => Some("md"),
        "text/csv" => Some("csv"),
        "text/tab-separated-values" => Some("tsv"),
        "application/json" => Some("json"),
        "application/yaml" => Some("yaml"),
        "application/xml" => Some("xml"),
        "text/html" => Some("html"),
        "audio/mpeg" => Some("mp3"),
        "audio/wav" => Some("wav"),
        "audio/ogg" => Some("ogg"),
        "audio/mp4" => Some("m4a"),
        "video/mp4" => Some("mp4"),
        "video/webm" => Some("webm"),
        "video/quicktime" => Some("mov"),
        "application/zip" => Some("zip"),
        "application/x-tar" => Some("tar"),
        "application/gzip" => Some("gz"),
        _ => None,
    }
}

fn percent_decode_utf8(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn sanitize_display_filename(raw: &str) -> Option<String> {
    let decoded = percent_decode_utf8(raw);
    let base = decoded
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .take(180)
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn sanitize_extension(filename: &str) -> Option<String> {
    let (_, ext) = filename.rsplit_once('.')?;
    let clean: String = ext
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(10)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if clean.is_empty() { None } else { Some(clean) }
}

fn is_raster_image_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}

async fn upload_handler(
    session_check: Option<Extension<SessionCheckLayer>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> impl IntoResponse {
    if let Err(msg) = validate_upload_origin(&headers) {
        return (
            StatusCode::FORBIDDEN,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "error": msg }).to_string(),
        );
    }

    let session_check = session_check.map(|Extension(SessionCheckLayer(check))| check);
    if let Err(msg) = verify_upload_auth(&headers, query.as_deref(), session_check.as_ref()) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "error": msg }).to_string(),
        );
    }

    if body.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "error": "Empty upload body" }).to_string(),
        );
    }

    if body.len() > MAX_UPLOAD_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "error": "Upload exceeds 50 MiB limit" }).to_string(),
        );
    }

    let raw_ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let header_mime = raw_ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let header_filename = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .and_then(sanitize_display_filename);

    let magic = detect_raster_magic(&body);
    let (media_type, disk_ext) = if let Some((magic_mime, magic_ext)) = magic {
        (magic_mime.to_owned(), magic_ext.to_owned())
    } else {
        let guessed_from_name = header_filename
            .as_deref()
            .map(Attachment::guess_media_type)
            .unwrap_or("application/octet-stream");

        let resolved_mime = if guessed_from_name != "application/octet-stream" {
            guessed_from_name.to_owned()
        } else if !header_mime.is_empty() && header_mime != "application/octet-stream" {
            header_mime.clone()
        } else {
            "application/octet-stream".to_owned()
        };

        let ext = header_filename
            .as_deref()
            .and_then(sanitize_extension)
            .or_else(|| ext_for_mime(&resolved_mime).map(str::to_owned))
            .unwrap_or_else(|| "bin".to_owned());

        (resolved_mime, ext)
    };

    let display_filename = header_filename.unwrap_or_else(|| format!("upload.{disk_ext}"));
    let kind = if is_raster_image_mime(&media_type) {
        "image"
    } else {
        "file"
    };

    let dir = std::env::temp_dir().join("hespa-uploads");
    if let Err(err) = tokio::fs::create_dir_all(&dir).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "error": format!("Failed to prepare upload directory: {err}") }).to_string(),
        );
    }

    let cap_before_write = MAX_UPLOAD_DIR_BYTES.saturating_sub(body.len() as u64);
    prune_upload_dir(&dir, Duration::from_secs(UPLOAD_TTL_SECS), cap_before_write).await;

    let stored_name = format!("{}.{disk_ext}", Uuid::new_v4());
    let path = dir.join(stored_name);
    if let Err(err) = tokio::fs::write(&path, &body).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json")],
            json!({ "error": format!("Failed to store upload: {err}") }).to_string(),
        );
    }

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        json!({
            "path": path.to_string_lossy(),
            "filename": display_filename,
            "media_type": media_type,
            "size_bytes": body.len(),
            "kind": kind,
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    struct RawHttpResponse {
        status_line: String,
        headers: String,
        body: String,
    }

    async fn http_request(
        router: Router,
        method: &str,
        path: &str,
        content_type: Option<&str>,
        extra_headers: &[(&str, &str)],
        payload: &[u8],
    ) -> Result<RawHttpResponse, Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let mut stream = TcpStream::connect(addr).await?;
        let has_host = extra_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("host"));
        let mut req = if has_host {
            format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n")
        } else {
            format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n")
        };
        if let Some(ct) = content_type {
            req.push_str(&format!("Content-Type: {ct}\r\n"));
        }
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        if !payload.is_empty() || method == "POST" {
            req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes()).await?;
        if !payload.is_empty() {
            stream.write_all(payload).await?;
        }
        stream.flush().await?;

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        server.abort();

        // Lossy: binary bodies (icons) only need their headers checked.
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (head, body) = text
            .split_once("\r\n\r\n")
            .ok_or("missing HTTP header/body separator")?;
        let mut lines = head.split("\r\n");
        let status_line = lines.next().ok_or("missing HTTP status line")?.to_owned();
        let headers = lines.collect::<Vec<_>>().join("\n").to_ascii_lowercase();

        Ok(RawHttpResponse {
            status_line,
            headers,
            body: body.to_owned(),
        })
    }

    async fn http_get(router: Router, path: &str) -> Result<RawHttpResponse, Box<dyn Error>> {
        http_request(router, "GET", path, None, &[], &[]).await
    }

    #[tokio::test]
    async fn index_serves_clean_semantic_html_shell_with_security_headers()
    -> Result<(), Box<dyn Error>> {
        let res = http_get(web_router(), "/").await?;

        assert!(
            res.status_line.contains("200 OK"),
            "unexpected status line: {}",
            res.status_line
        );
        assert!(
            res.headers
                .contains("content-type: text/html; charset=utf-8"),
            "unexpected headers: {}",
            res.headers
        );
        assert!(res.headers.contains("x-content-type-options: nosniff"));
        assert!(res.headers.contains("x-frame-options: deny"));
        assert!(res.headers.contains("content-security-policy:"));
        assert!(res.headers.contains("script-src 'self'"));
        assert!(res.body.contains("<!DOCTYPE html>"));
        assert!(res.body.contains("/app.css"));
        assert!(res.body.contains("/app.js"));
        assert!(res.body.contains("/manifest.webmanifest"));
        assert!(res.body.contains("<div id=\"root\"></div>"));
        assert!(
            !res.body.contains("<style>"),
            "index.html should stay semantic without inline <style>"
        );
        assert!(
            !res.body.contains("src=\"\""),
            "index.html must not ship empty img src attributes"
        );
        assert!(
            !res.body.contains("Alt+"),
            "index.html must not contain Alt+"
        );
        Ok(())
    }

    #[tokio::test]
    async fn client_routes_serve_the_app_shell() -> Result<(), Box<dyn Error>> {
        let mut paths = client_view_routes();
        assert_eq!(paths.len(), 14, "routes.json must parse: {paths:?}");
        assert!(paths.contains(&"/needs".to_owned()) && paths.contains(&"/settings".to_owned()));
        paths.extend(
            [
                "/b/coder",
                "/b/My%20Bot/s/0b7f6c1e-3c47-4d55-9a57-1e8d1d2f5a10",
                "/room/0b7f6c1e-3c47-4d55-9a57-1e8d1d2f5a10",
            ]
            .map(str::to_owned),
        );
        for path in paths {
            let res = http_get(web_router(), &path).await?;
            assert!(
                res.status_line.contains("200 OK"),
                "{path}: {}",
                res.status_line
            );
            assert!(
                res.headers.contains("content-type: text/html"),
                "{path}: {}",
                res.headers
            );
            assert!(
                res.body.contains("/app.js"),
                "{path}: shell must load /app.js"
            );
        }
        // Assets are referenced with absolute paths so nested routes load them.
        assert!(INDEX_HTML.contains("src=\"/app.js\""));
        assert!(INDEX_HTML.contains("href=\"/app.css\""));
        // Daemon and unknown paths are not swallowed by the shell.
        for path in [
            "/ws",
            "/health",
            "/mcp",
            "/v1/models",
            "/b",
            "/kanban/extra",
            "/unknown",
        ] {
            let res = http_get(web_router(), path).await?;
            assert!(
                res.status_line.contains("404"),
                "{path}: {}",
                res.status_line
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn every_manifest_icon_is_served_as_png() -> Result<(), Box<dyn Error>> {
        let manifest: serde_json::Value = serde_json::from_str(MANIFEST_JSON)?;
        let icons = manifest["icons"]
            .as_array()
            .ok_or("manifest has no icons")?;
        let mut png_paths: Vec<String> = icons
            .iter()
            .filter_map(|i| i["src"].as_str())
            .filter(|src| src.starts_with("/icons/"))
            .map(str::to_owned)
            .collect();
        assert!(png_paths.len() >= 3, "manifest should list PNG icons");
        assert!(
            icons
                .iter()
                .any(|i| i["purpose"].as_str() == Some("maskable")),
            "manifest needs a maskable icon"
        );
        // Icons referenced from index.html too.
        png_paths.push("/icons/apple-touch-icon.png".to_owned());
        png_paths.push("/icons/badge-96.png".to_owned());
        for path in png_paths {
            let res = http_get(web_router(), &path).await?;
            assert!(
                res.status_line.contains("200 OK"),
                "{path}: {}",
                res.status_line
            );
            assert!(
                res.headers.contains("content-type: image/png"),
                "{path}: {}",
                res.headers
            );
            assert!(res.headers.contains("etag:"), "{path}: {}", res.headers);
        }
        for (name, bytes) in ICONS {
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{name} is not a PNG"
            );
        }
        let missing = http_get(web_router(), "/icons/nope.png").await?;
        assert!(
            missing.status_line.contains("404"),
            "{}",
            missing.status_line
        );
        Ok(())
    }

    #[tokio::test]
    async fn css_serves_etag_304_and_dark_neutral_design_system() -> Result<(), Box<dyn Error>> {
        let res = http_get(web_router(), "/app.css").await?;

        assert!(
            res.status_line.contains("200 OK"),
            "unexpected status line: {}",
            res.status_line
        );
        assert!(
            res.headers
                .contains("content-type: text/css; charset=utf-8"),
            "unexpected headers: {}",
            res.headers
        );
        assert!(
            res.headers
                .contains("cache-control: public, max-age=0, must-revalidate")
        );
        assert!(res.headers.contains("x-content-type-options: nosniff"));
        assert!(res.headers.contains("x-frame-options: deny"));
        assert!(res.headers.contains(&format!("etag: {}", css_etag())));

        // If-None-Match matching ETag returns 304 Not Modified with empty body.
        let cached = http_request(
            web_router(),
            "GET",
            "/app.css",
            None,
            &[("If-None-Match", css_etag())],
            &[],
        )
        .await?;
        assert!(
            cached.status_line.contains("304 Not Modified"),
            "expected 304 Not Modified, got: {}",
            cached.status_line
        );
        assert!(cached.body.is_empty());

        for token in [
            ":root",
            ".dark",
            "--background",
            "--foreground",
            "--sidebar",
            "oklch(",
            ".hespa-md",
            ".md-table-wrap",
            ".diff-line",
            "prefers-reduced-motion",
            "safe-area-inset-top",
            "safe-area-inset-bottom",
            ".touch-visible",
        ] {
            assert!(res.body.contains(token), "missing CSS token: {token}");
        }
        assert!(
            !res.body.to_ascii_lowercase().contains("pastel"),
            "app.css must stay strictly neutral (no pastel themes)"
        );
        Ok(())
    }

    #[tokio::test]
    async fn js_serves_etag_304_ws_v5_handshake_and_full_v04_features() -> Result<(), Box<dyn Error>>
    {
        let res = http_get(web_router(), "/app.js").await?;

        assert!(
            res.status_line.contains("200 OK"),
            "unexpected status line: {}",
            res.status_line
        );
        assert!(
            res.headers
                .contains("content-type: application/javascript; charset=utf-8"),
            "unexpected headers: {}",
            res.headers
        );
        assert!(
            res.headers
                .contains("cache-control: public, max-age=0, must-revalidate")
        );
        assert!(res.headers.contains(&format!("etag: {}", js_etag())));

        let cached = http_request(
            web_router(),
            "GET",
            "/app.js",
            None,
            &[("If-None-Match", js_etag())],
            &[],
        )
        .await?;
        assert!(cached.status_line.contains("304 Not Modified"));
        assert!(cached.body.is_empty());

        // Features live in the entry and in its lazily loaded chunks.
        let res = RawHttpResponse {
            body: full_bundle(),
            ..res
        };
        assert!(res.body.contains("/ws"));
        assert!(res.body.contains("protocol_version:5"));
        assert!(res.body.contains("hespa-web"));

        // Live remote Tailscale session streaming frames
        for token in [
            "remote_list_sessions",
            "remote_subscribe",
            "remote_replay",
            "remote_event",
            "remote_send_message",
            "remote_interrupt",
            "remote_respond_permission",
            "add_host",
            "remove_host",
            "remote_sessions",
        ] {
            assert!(
                res.body.contains(token),
                "missing remote streaming token: {token}"
            );
        }

        // Cognitive memory + bi-temporal time-travel frames
        for token in [
            "list_memory",
            "recall_memory",
            "remember_memory",
            "confirm_memory",
            "invalidate_memory",
            "memory_history",
            "as_of",
            "export_memory",
            "forget_memory",
            "review_memory",
            "memory_review",
            "memory_forgotten",
        ] {
            assert!(res.body.contains(token), "missing memory token: {token}");
        }

        // War-rooms, worktree actions, checkpoints, audit, knowledge & quota
        for token in [
            "list_rooms",
            "create_room",
            "list_room_messages",
            "send_room_message",
            "room_message_added",
            "worktree_action",
            "worktree_diff_files",
            "submit_review_comments",
            "open_worktree_pr",
            "plan_epic",
            "reviewer_bot_id",
            "rebase_merge",
            "list_playbooks",
            "ingest_playbook_source",
            "synthesize_playbook",
            "consult_playbook",
            "contribute_playbook",
            "list_checkpoints",
            "rewind_checkpoint",
            "list_audit",
            "list_knowledge",
            "search_knowledge",
            "save_knowledge",
            "get_quota_stats",
        ] {
            assert!(
                res.body.contains(token),
                "missing v0.3 workspace token: {token}"
            );
        }

        // Jobs & Library + catalog / recipe gallery
        for token in [
            "create_job",
            "toggle_job",
            "delete_job",
            "pre_check_cmd",
            "assign_library_item",
            "list_catalog",
            "add_catalog_recipe",
            "MCP & Skill Catalog",
            "Ready-made Routines",
        ] {
            assert!(
                res.body.contains(token),
                "missing wizard/library token: {token}"
            );
        }

        // Composer settings + Slash commands + Attachments + Protocol v5 features
        for token in [
            "update_bot",
            "delete_bot",
            "search_history",
            "search_results",
            "/sw.js",
            "bypassPermissions",
            "acceptEdits",
            "xhigh",
            "slash_commands",
            "/upload",
            "active_goals",
            "active_loops",
            "kanban_open_count",
            "set_goal",
            "goal_action",
            "goal_updated",
            "goal_status_changed",
            "set_loop",
            "loop_action",
            "loop_updated",
            "loop_tick",
            "list_kanban",
            "get_kanban_task",
            "create_kanban_task",
            "update_kanban_task",
            "add_kanban_comment",
            "delete_kanban_task",
            "dispatch_kanban",
            "kanban_board",
            "kanban_task_detail",
            "kanban_task_updated",
            "kanban_task_deleted",
            "ask_btw",
            "btw_reply",
            "run_background",
            "background_started",
            "handoff_session",
            "handoff_result",
            "export_session",
            "session_exported",
            "complete_context_ref",
            "context_ref_completions",
            "list_hooks",
            "upsert_hook",
            "delete_hook",
            "test_hook",
            "hooks_list",
            "hook_tested",
            "deliverables",
            "/deliverables/",
            "bot_created",
            "session_updated",
            "X-Filename",
            "size_bytes",
            "md-table-wrap",
            "num-cell",
            // v0.4.0 Competitive Upgrades: Sandbox, Mesh Auth, Pairing, Portable Skills, Job Scratch, CI Contracts
            "set_bot_sandbox",
            "list_bot_sandboxes",
            "bot_sandboxes",
            "set_host_auth",
            "host_auth_updated",
            "list_pairing_codes",
            "approve_pairing_code",
            "reject_pairing_code",
            "pairing_codes",
            "pairing_resolved",
            "install_library_skill",
            "curate_library_item",
            "list_library_meta",
            "library_meta",
            "get_job_scratch",
            "update_job_scratch",
            "job_scratch",
            "set_kanban_contract",
            "list_kanban_contracts",
            "kanban_contracts",
            "Channel Pairing Requests",
            "Container Sandbox",
            "Auth Token Env",
            "CI Completion Contract",
            "Private Job Scratchpad",
            "antigravity",
            "Antigravity CLI",
            "/remember",
            "Memory saved:",
            "clear_session",
            "/clear",
            "Context cleared",
            "Reset session context",
            "default (engine default)",
            "Custom model ID",
            "[default | <model-id>]",
            "display_name",
            // Scientific Recursive Self-Improvement (Layer A: ACE/GEPA + Layer B: DGM/HGM)
            "list_evolution",
            "mine_friction",
            "evolve_bot",
            "promote_evolution_candidate",
            "reject_evolution_candidate",
            "rollback_evolution_candidate",
            "create_evolution_campaign",
            "step_evolution_campaign",
            "delete_evolution_campaign",
            "discard_evolution_variant",
            "evolution_snapshot",
            "evolution_candidate_updated",
            "evolution_variant_updated",
            "evolution_summary_updated",
            "/evolve",
            // Routines & Jobs (Local TZ, Edit, Run Now, Run History, System Actions, Delivery, Presets)
            "update_job",
            "run_job_now",
            "list_job_runs",
            "job_runs",
            "job_run_updated",
            "evolve_layer_a",
            "evolve_layer_b",
            "playbook_queue",
            "inbox_on_output",
            "channel_push",
            "use_local_tz",
            "/routines",
            "Routines & Jobs",
            "Nightly Skill Evolution",
            "Weekly Code Archive",
            "Daily Auto-Backup",
            "Repo CI Watcher",
            "Morning Brief",
            // Auto-confirm for Memory & Evolution
            "get_auto_confirm",
            "set_auto_confirm",
            "auto_confirm_settings",
            "Auto-confirm: ",
            "All boards",
        ] {
            assert!(
                res.body.contains(token),
                "missing Protocol v5 / UX token: {token}"
            );
        }

        assert!(
            !res.body.contains("[default | opus | sonnet | haiku]"),
            "app.js must use engine-agnostic /model hint rather than hardcoded Claude aliases"
        );
        assert!(
            !res.body.to_ascii_lowercase().contains("pastel-goth"),
            "app.js must not reference pastel-goth"
        );
        assert!(!res.body.contains("Alt+"), "app.js must not contain Alt+");
        Ok(())
    }

    #[tokio::test]
    async fn sw_js_serves_service_worker_with_root_scope() -> Result<(), Box<dyn Error>> {
        let res = http_get(web_router(), "/sw.js").await?;
        assert!(res.status_line.contains("200 OK"));
        assert!(
            res.headers
                .contains("content-type: application/javascript; charset=utf-8")
        );
        assert!(res.headers.contains("service-worker-allowed: /"));
        assert!(res.headers.contains("x-content-type-options: nosniff"));
        assert!(res.body.contains("hespa-pwa-shell"));
        assert!(res.body.contains("/app.js"));
        Ok(())
    }

    /// `app.js` plus every lazily loaded chunk.
    fn full_bundle() -> String {
        let mut out = APP_JS.to_owned();
        for (_, body) in CHUNKS {
            out.push('\n');
            out.push_str(body);
        }
        out
    }

    /// Chunk names referenced by the entry, the shell and the chunks themselves.
    fn referenced_chunks() -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        let sources = [INDEX_HTML.to_owned(), full_bundle()];
        for src in &sources {
            for (idx, _) in src.match_indices("chunks/") {
                let rest = &src[idx + "chunks/".len()..];
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                    .collect();
                if name.ends_with(".js") {
                    out.insert(name);
                }
            }
        }
        out
    }

    #[test]
    fn web_pwa_is_split_into_lazy_chunks_that_are_all_embedded() {
        assert!(
            CHUNKS.len() >= 3,
            "expected vendor and lazy view chunks, found {}",
            CHUNKS.len()
        );
        let embedded: std::collections::BTreeSet<String> =
            CHUNKS.iter().map(|(n, _)| (*n).to_owned()).collect();
        let referenced = referenced_chunks();
        assert!(!referenced.is_empty(), "app.js references no chunks");
        for name in &referenced {
            assert!(
                embedded.contains(name),
                "chunk {name} is referenced but not embedded (rebuild the frontend)"
            );
        }
        assert!(
            APP_JS.len() < 700_000,
            "app.js is {} bytes: views and dialogs should load as chunks",
            APP_JS.len()
        );
    }

    #[tokio::test]
    async fn chunks_are_served_immutable_with_etag() -> Result<(), Box<dyn Error>> {
        let Some((name, body)) = CHUNKS.first() else {
            return Err("no chunks embedded".into());
        };
        let path = format!("/chunks/{name}");
        let res = http_get(web_router(), &path).await?;
        assert!(res.status_line.contains("200 OK"), "{}", res.status_line);
        assert!(
            res.headers
                .contains("content-type: application/javascript; charset=utf-8")
        );
        assert!(
            res.headers
                .contains("cache-control: public, max-age=31536000, immutable")
        );
        assert_eq!(res.body.len(), body.len());
        let etag = compute_strong_etag(body.as_bytes());
        let cached = http_request(
            web_router(),
            "GET",
            &path,
            None,
            &[("If-None-Match", etag.as_str())],
            &[],
        )
        .await?;
        assert!(cached.status_line.contains("304 Not Modified"));

        let missing = http_get(web_router(), "/chunks/missing-0000.js").await?;
        assert!(missing.status_line.contains("404"));
        Ok(())
    }

    #[tokio::test]
    async fn sw_precaches_every_chunk() -> Result<(), Box<dyn Error>> {
        let res = http_get(web_router(), "/sw.js").await?;
        assert!(res.body.starts_with("const PRECACHE_CHUNKS = ["));
        for (name, _) in CHUNKS {
            assert!(
                res.body.contains(&format!("\"/chunks/{name}\"")),
                "sw.js does not precache {name}"
            );
        }
        assert!(res.body.contains("PRECACHE_CHUNKS"));
        Ok(())
    }

    #[test]
    fn embedded_assets_have_zero_cjk_and_zero_alt_shortcuts() {
        let bundle = full_bundle();
        for (name, content) in [
            ("index.html", INDEX_HTML),
            ("app.css", APP_CSS),
            ("app.js + chunks", bundle.as_str()),
            ("manifest.webmanifest", MANIFEST_JSON),
            ("sw.js", SW_JS),
        ] {
            assert!(!content.contains("Alt+"), "{name} must not contain Alt+");
            for ch in content.chars() {
                let is_cjk = ('\u{4E00}'..='\u{9FFF}').contains(&ch)
                    || ('\u{3040}'..='\u{30FF}').contains(&ch)
                    || ('\u{AC00}'..='\u{D7AF}').contains(&ch);
                assert!(!is_cjk, "{name} must not contain CJK character: {ch}");
            }
        }
    }

    #[tokio::test]
    async fn manifest_serves_valid_pwa_json() -> Result<(), Box<dyn Error>> {
        let res = http_get(web_router(), "/manifest.webmanifest").await?;

        assert!(
            res.status_line.contains("200 OK"),
            "unexpected status line: {}",
            res.status_line
        );
        assert!(
            res.headers
                .contains("content-type: application/manifest+json"),
            "unexpected headers: {}",
            res.headers
        );

        let parsed: serde_json::Value = serde_json::from_str(&res.body)?;
        assert_eq!(parsed["name"], "Hespa");
        assert_eq!(parsed["start_url"], "/");
        assert_eq!(parsed["display"], "standalone");
        assert_eq!(parsed["background_color"], "#09090b");
        assert_eq!(parsed["theme_color"], "#09090b");
        Ok(())
    }

    #[tokio::test]
    async fn upload_rejects_cross_origin_and_verifies_auth_tokens() -> Result<(), Box<dyn Error>> {
        // Cross-origin Origin header must be rejected with 403 Forbidden.
        let evil = http_request(
            web_router(),
            "POST",
            "/upload",
            Some("text/plain"),
            &[("Origin", "https://evil.example")],
            b"hello",
        )
        .await?;
        assert!(
            evil.status_line.contains("403"),
            "expected 403 for cross-origin upload, got: {}",
            evil.status_line
        );

        // Same-origin loopback Origin passes validation.
        let mut same_hdrs = HeaderMap::new();
        same_hdrs.insert(header::HOST, HeaderValue::from_static("127.0.0.1:7420"));
        same_hdrs.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:7420"),
        );
        assert!(validate_upload_origin(&same_hdrs).is_ok());

        // Cross-port loopback Origin is rejected.
        let mut diff_port = HeaderMap::new();
        diff_port.insert(header::HOST, HeaderValue::from_static("127.0.0.1:7420"));
        diff_port.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:9999"),
        );
        assert!(validate_upload_origin(&diff_port).is_err());

        // Auth verification: HESPA_AUTH_TOKEN enforces auth even on loopback.
        let mut loopback_hdrs = HeaderMap::new();
        loopback_hdrs.insert(header::HOST, HeaderValue::from_static("127.0.0.1:7420"));
        assert!(
            verify_upload_auth_with(&loopback_hdrs, None, Some("secret123"), None, None).is_err()
        );

        let mut bearer_hdrs = loopback_hdrs.clone();
        bearer_hdrs.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer secret123"),
        );
        assert!(verify_upload_auth_with(&bearer_hdrs, None, Some("secret123"), None, None).is_ok());

        // The raw token in a cookie is not accepted; a session the daemon validates is.
        let mut cookie_hdrs = loopback_hdrs.clone();
        cookie_hdrs.insert(
            header::COOKIE,
            HeaderValue::from_static("foo=bar; hespa_session=secret123"),
        );
        assert!(
            verify_upload_auth_with(&cookie_hdrs, None, Some("secret123"), None, None).is_err()
        );
        let check: SessionCheck = std::sync::Arc::new(|h: &HeaderMap| {
            h.get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|c| c.contains("hespa_session=hs1.valid"))
        });
        let mut session_hdrs = loopback_hdrs.clone();
        session_hdrs.insert(
            header::COOKIE,
            HeaderValue::from_static("hespa_session=hs1.valid"),
        );
        assert!(
            verify_upload_auth_with(&session_hdrs, None, Some("secret123"), None, Some(&check))
                .is_ok()
        );
        assert!(
            verify_upload_auth_with(&cookie_hdrs, None, Some("secret123"), None, Some(&check))
                .is_err()
        );

        assert!(
            verify_upload_auth_with(
                &loopback_hdrs,
                Some("a=1&token=secret123"),
                Some("secret123"),
                None,
                None
            )
            .is_ok()
        );

        // Non-loopback host requires disk token or env token (fails closed without token).
        let mut tailscale_hdrs = HeaderMap::new();
        tailscale_hdrs.insert(
            header::HOST,
            HeaderValue::from_static("mac-studio.ts.net:7420"),
        );
        assert!(
            verify_upload_auth_with(&tailscale_hdrs, None, None, Some("disktok"), None).is_err()
        );
        assert!(
            verify_upload_auth_with(
                &tailscale_hdrs,
                Some("token=disktok"),
                None,
                Some("disktok"),
                None
            )
            .is_ok()
        );
        assert!(verify_upload_auth_with(&tailscale_hdrs, None, None, None, None).is_err());

        Ok(())
    }

    #[tokio::test]
    async fn prune_upload_dir_enforces_size_cap_and_ttl() -> Result<(), Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("hespa-upload-prune-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&dir).await?;

        let f1 = dir.join("oldest.bin");
        let f2 = dir.join("newer.bin");
        tokio::fs::write(&f1, vec![b'a'; 1024]).await?;
        tokio::time::sleep(Duration::from_millis(30)).await;
        tokio::fs::write(&f2, vec![b'b'; 1024]).await?;

        // Size cap of 1200 bytes should evict oldest.bin and keep newer.bin.
        prune_upload_dir(&dir, Duration::from_secs(3600), 1200).await;
        assert!(!f1.exists(), "oldest file should be pruned for size cap");
        assert!(f2.exists(), "newer file should remain within size cap");

        // Zero TTL should evict remaining file.
        tokio::time::sleep(Duration::from_millis(20)).await;
        prune_upload_dir(&dir, Duration::from_millis(1), 10_000).await;
        assert!(!f2.exists(), "expired file should be pruned by TTL");

        let _ = tokio::fs::remove_dir_all(&dir).await;
        Ok(())
    }

    #[tokio::test]
    async fn upload_accepts_images_pdfs_and_text_with_safe_paths_and_limits()
    -> Result<(), Box<dyn Error>> {
        assert_eq!(MAX_UPLOAD_BYTES, 50 * 1024 * 1024);

        // 1. Raster image upload (detected by magic bytes even with octet-stream header)
        let png_bytes: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        let res = http_request(
            web_router(),
            "POST",
            "/upload",
            Some("application/octet-stream"),
            &[("X-Filename", "screenshot%201.png")],
            png_bytes,
        )
        .await?;
        assert!(
            res.status_line.contains("200 OK"),
            "unexpected status: {} {}",
            res.status_line,
            res.body
        );
        let parsed: serde_json::Value = serde_json::from_str(&res.body)?;
        let img_path = parsed["path"]
            .as_str()
            .ok_or("missing path in image upload response")?;
        assert_eq!(parsed["filename"], "screenshot 1.png");
        assert_eq!(parsed["media_type"], "image/png");
        assert_eq!(parsed["size_bytes"], png_bytes.len());
        assert_eq!(parsed["kind"], "image");
        assert!(img_path.ends_with(".png"));
        assert_eq!(tokio::fs::read(img_path).await?, png_bytes);
        let _ = tokio::fs::remove_file(img_path).await;

        // 2. PDF upload
        let pdf_bytes: &[u8] = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
        let pdf_res = http_request(
            web_router(),
            "POST",
            "/upload",
            Some("application/pdf"),
            &[("X-Filename", "Q4%20Report.pdf")],
            pdf_bytes,
        )
        .await?;
        assert!(
            pdf_res.status_line.contains("200 OK"),
            "unexpected PDF status: {} {}",
            pdf_res.status_line,
            pdf_res.body
        );
        let pdf_json: serde_json::Value = serde_json::from_str(&pdf_res.body)?;
        let pdf_path = pdf_json["path"]
            .as_str()
            .ok_or("missing path in PDF upload response")?;
        assert_eq!(pdf_json["filename"], "Q4 Report.pdf");
        assert_eq!(pdf_json["media_type"], "application/pdf");
        assert_eq!(pdf_json["size_bytes"], pdf_bytes.len());
        assert_eq!(pdf_json["kind"], "file");
        assert!(pdf_path.ends_with(".pdf"));
        assert_eq!(tokio::fs::read(pdf_path).await?, pdf_bytes);
        let _ = tokio::fs::remove_file(pdf_path).await;

        // 3. Plain text / CSV upload with path traversal in X-Filename
        let csv_bytes: &[u8] = b"name,score\nhespa,100\n";
        let csv_res = http_request(
            web_router(),
            "POST",
            "/upload",
            Some("text/plain"),
            &[("X-Filename", "../../etc/scores.csv")],
            csv_bytes,
        )
        .await?;
        assert!(
            csv_res.status_line.contains("200 OK"),
            "unexpected CSV status: {} {}",
            csv_res.status_line,
            csv_res.body
        );
        let csv_json: serde_json::Value = serde_json::from_str(&csv_res.body)?;
        let csv_path = csv_json["path"]
            .as_str()
            .ok_or("missing path in CSV upload response")?;
        assert_eq!(csv_json["filename"], "scores.csv");
        assert_eq!(csv_json["media_type"], "text/csv");
        assert_eq!(csv_json["size_bytes"], csv_bytes.len());
        assert_eq!(csv_json["kind"], "file");
        assert!(!csv_path.contains(".."));
        assert!(csv_path.ends_with(".csv"));
        assert_eq!(tokio::fs::read(csv_path).await?, csv_bytes);
        let _ = tokio::fs::remove_file(csv_path).await;

        // 4. Empty body rejected with 400
        let empty = http_request(
            web_router(),
            "POST",
            "/upload",
            Some("application/pdf"),
            &[],
            &[],
        )
        .await?;
        assert!(
            empty.status_line.contains("400"),
            "expected 400 for empty upload, got: {}",
            empty.status_line
        );

        // 5. >50 MiB guard returns 413 Payload Too Large
        let oversized = upload_handler(
            None,
            HeaderMap::new(),
            RawQuery(None),
            Bytes::from(vec![b'a'; MAX_UPLOAD_BYTES + 1]),
        )
        .await
        .into_response();
        assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);

        Ok(())
    }

    #[tokio::test]
    async fn web_router_merges_with_custom_state() -> Result<(), Box<dyn Error>> {
        #[derive(Clone)]
        struct DummyState;

        let merged: Router = Router::<DummyState>::new()
            .route("/health", get(|| async { "ok" }))
            .merge(web_router())
            .with_state(DummyState);

        let res = http_get(merged, "/").await?;
        assert!(res.status_line.contains("200 OK"));
        assert!(res.body.contains("Hespa"));
        Ok(())
    }
}

/// Property tests for the upload `Origin`/`Host` guard.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod origin_proptests {
    use super::*;
    use proptest::prelude::*;

    fn headers(origin: Option<&str>, host: Option<&str>) -> Option<HeaderMap> {
        let mut map = HeaderMap::new();
        if let Some(origin) = origin {
            map.insert(header::ORIGIN, HeaderValue::from_str(origin).ok()?);
        }
        if let Some(host) = host {
            map.insert(header::HOST, HeaderValue::from_str(host).ok()?);
        }
        Some(map)
    }

    fn noisy() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            prop_oneof![
                Just(':'),
                Just('/'),
                Just('['),
                Just(']'),
                Just('@'),
                Just('#'),
                Just('?'),
                Just('.'),
                Just(' '),
                Just('\t'),
                proptest::char::range('0', '9'),
                proptest::char::range('a', 'z'),
                any::<char>(),
            ],
            0..40,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    fn host() -> impl Strategy<Value = String> {
        prop_oneof![
            "[a-z][a-z0-9-]{0,10}(\\.[a-z][a-z0-9-]{0,10}){0,3}",
            (any::<u8>(), any::<u8>(), any::<u8>(), any::<u8>())
                .prop_map(|(a, b, c, d)| format!("{a}.{b}.{c}.{d}")),
            any::<[u16; 8]>().prop_map(|s| format!(
                "[{}]",
                std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7])
            )),
            Just("localhost".to_owned()),
            Just("[::1]".to_owned()),
            Just("127.0.0.1".to_owned()),
        ]
    }

    fn authority(host: &str, port: Option<u16>) -> String {
        port.map_or_else(|| host.to_owned(), |p| format!("{host}:{p}"))
    }

    /// Found by `userinfo_and_fragments_never_smuggle_a_loopback_origin`: the lax parser
    /// read `evil.com#.localhost` as a `*.localhost` host.
    #[test]
    fn fragment_suffix_is_not_a_loopback_origin() {
        let map = headers(Some("http://evil.com#.localhost"), None).unwrap();
        assert!(validate_upload_origin(&map).is_err());
        let map = headers(None, Some("evil.com#.localhost")).unwrap();
        assert!(is_non_loopback_request(&map));
    }

    proptest! {
        #[test]
        fn parsers_never_panic_and_yield_plain_hosts(raw in noisy(), scheme in prop_oneof![
            Just(""), Just("http://"), Just("https://")
        ]) {
            let origin = format!("{scheme}{raw}");
            for host in parse_origin(&origin).map(|o| o.0).into_iter()
                .chain(parse_authority(&raw).map(|a| a.0))
            {
                prop_assert!(!host.is_empty());
                prop_assert!(!host.contains(['/', '?', '#', '@', '[', ']']));
                prop_assert!(!host.chars().any(char::is_whitespace));
            }
            if let Some(map) = headers(Some(&origin), Some(&raw)) {
                let _ = validate_upload_origin(&map);
                let _ = is_non_loopback_request(&map);
            }
        }

        #[test]
        fn origin_round_trips(host in host(), port in proptest::option::of(any::<u16>()), tls in any::<bool>()) {
            let scheme = if tls { "https" } else { "http" };
            let origin = format!("{scheme}://{}", authority(&host, port));
            let (parsed_host, parsed_port, default_port) = parse_origin(&origin).unwrap();
            prop_assert_eq!(parsed_host, host.trim_start_matches('[').trim_end_matches(']'));
            prop_assert_eq!(parsed_port, port);
            prop_assert_eq!(default_port, if tls { 443 } else { 80 });
        }

        #[test]
        fn foreign_origin_is_rejected(
            origin_host in host(),
            req_host in host(),
            origin_port in proptest::option::of(any::<u16>()),
            req_port in proptest::option::of(any::<u16>()),
        ) {
            let origin = format!("http://{}", authority(&origin_host, origin_port));
            let map = headers(Some(&origin), Some(&authority(&req_host, req_port))).unwrap();
            let bare = |h: &str| h.trim_start_matches('[').trim_end_matches(']').to_owned();
            let same_port = origin_port.unwrap_or(80) == req_port.unwrap_or(80);
            let same_host = bare(&origin_host) == bare(&req_host)
                || (is_loopback_host(&bare(&origin_host)) && is_loopback_host(&bare(&req_host)));
            prop_assert_eq!(validate_upload_origin(&map).is_ok(), same_host && same_port);
        }

        #[test]
        fn userinfo_and_fragments_never_smuggle_a_loopback_origin(
            evil in "[a-z]{1,10}\\.(com|net|org)",
            trick in prop_oneof![
                Just("{evil}@localhost"), Just("localhost@{evil}"), Just("{evil}#.localhost"),
                Just("{evil}?.localhost"), Just("localhost.{evil}"), Just("{evil} .localhost"),
                Just("127.0.0.1.{evil}"),
            ],
        ) {
            let origin = format!("http://{}", trick.replace("{evil}", &evil));
            let map = headers(Some(&origin), None).unwrap();
            prop_assert!(validate_upload_origin(&map).is_err(), "accepted {origin}");
            let map = headers(None, Some(&trick.replace("{evil}", &evil))).unwrap();
            prop_assert!(is_non_loopback_request(&map));
        }
    }
}
