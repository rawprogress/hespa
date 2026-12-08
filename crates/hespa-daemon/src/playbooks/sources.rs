//! Universal multi-media & multi-content source normalization for Hespa Playbooks.
//!
//! Converts diverse sources into a unified [`NormalizedSource`] representation:
//! - Web articles, documentation pages, GitHub issues/PRs/blobs/gists, RSS/Atom feeds
//! - PDF documents & slide decks (`pdftotext`, optional `pdftoppm` visual page renders)
//! - DOCX & EPUB documents (`unzip`)
//! - Audio & podcasts (`.mp3`/`.wav`/`.m4a`/`.ogg`/`.flac`/`.opus` via `ffmpeg` + `whisper-cli`)
//! - Video (YouTube/Vimeo/Twitch/Loom/direct URLs via `yt-dlp`, or local `.mp4`/`.mkv`/`.mov`/`.webm` via `ffmpeg`)
//! - Images & visual diagrams (`.png`/`.jpg`/`.jpeg`/`.webp` single file or image directory)
//! - Local codebases & project folders (respecting Hespa's sensitive-path blocklist)
//! - Plain text / Markdown / code / JSON / TOML / YAML / CSV files
//! - Live Hespa sessions (`session:<uuid>` distilled straight from `hespa.db`)

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hespa_proto::{EventPayload, PlaybookSourceKind};
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

use crate::context_refs::is_sensitive_path;
use crate::db::Store;
use crate::playbooks::store::{binary_in_path, slugify, truncate_chars};

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const MEDIA_CMD_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_TEXT_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
const MAX_MEDIA_RESPONSE_BYTES: usize = 50 * 1024 * 1024;
const MAX_HTTP_REDIRECTS: usize = 5;
const MAX_TEXT_CHARS: usize = 180_000;
const MAX_CODEBASE_FILES: usize = 40;
const MAX_CODEBASE_BYTES: usize = 160 * 1024;
const DEFAULT_SEGMENT_SECS: f64 = 420.0;

/// Options controlling source normalization (vision frames, frame width, text-only mode).
#[derive(Debug, Clone)]
pub struct SourceNormalizeOptions {
    pub vision_enabled: bool,
    pub text_only: bool,
    pub max_frames_per_segment: u32,
    pub max_frame_width: u32,
}

impl Default for SourceNormalizeOptions {
    fn default() -> Self {
        Self {
            vision_enabled: false,
            text_only: false,
            max_frames_per_segment: 8,
            max_frame_width: 1280,
        }
    }
}

/// A single logical chapter/section/page-group inside a [`NormalizedSource`].
#[derive(Debug, Clone)]
pub struct SourceSegment {
    pub index: usize,
    pub title: String,
    pub range_label: String,
    pub text: String,
    pub image_paths: Vec<PathBuf>,
    pub image_labels: Vec<String>,
}

/// Unified intermediate representation consumed by the Playbooks observation pipeline.
#[derive(Debug, Clone)]
pub struct NormalizedSource {
    pub kind: PlaybookSourceKind,
    pub source_type: String,
    pub slug_hint: String,
    pub title: String,
    pub creator: String,
    pub source_url: String,
    pub published: String,
    pub duration_label: String,
    pub description: String,
    pub transcript_source: String,
    pub full_text: String,
    pub segments: Vec<SourceSegment>,
    /// Temporary scratch directories cleaned up after ingestion completes.
    pub scratch_dirs: Vec<PathBuf>,
}

impl NormalizedSource {
    pub fn cleanup_scratch(&self) {
        for dir in &self.scratch_dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// RAII guard for a temporary scratch directory that removes it on drop unless
/// ownership is explicitly transferred via [`ScratchGuard::into_path`].
#[derive(Debug)]
struct ScratchGuard {
    path: Option<PathBuf>,
}

impl ScratchGuard {
    fn new(cache_root: &Path, prefix: &str) -> Result<Self, String> {
        let dir = make_scratch_dir(cache_root, prefix)?;
        Ok(Self { path: Some(dir) })
    }

    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    fn into_path(mut self) -> Option<PathBuf> {
        self.path.take()
    }
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.path.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Normalizes any supported target (URL, local file/folder, or `session:<uuid>`) into [`NormalizedSource`].
pub async fn normalize_source(
    target: &str,
    store: Option<&Store>,
    http_client: &reqwest::Client,
    cache_root: &Path,
    opts: &SourceNormalizeOptions,
) -> Result<NormalizedSource, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("ingest target cannot be empty".to_owned());
    }

    // 1. Live Hespa Session (`session:<uuid>`)
    if let Some(id_str) = trimmed.strip_prefix("session:") {
        let session_id = Uuid::parse_str(id_str.trim())
            .map_err(|e| format!("invalid session UUID `{id_str}`: {e}"))?;
        let db = store.ok_or_else(|| "daemon store unavailable for session ingest".to_owned())?;
        return normalize_hespa_session(db, session_id);
    }

    // 2. HTTP / HTTPS URLs
    if is_http_url(trimmed) {
        if is_video_platform_url(trimmed) {
            return normalize_online_video(trimmed, cache_root, opts).await;
        }
        if is_direct_media_url(trimmed, &["mp4", "mkv", "mov", "webm"]) {
            return normalize_online_video(trimmed, cache_root, opts).await;
        }
        if is_direct_media_url(trimmed, &["mp3", "wav", "m4a", "ogg", "flac", "opus"]) {
            return normalize_remote_audio(trimmed, http_client, cache_root).await;
        }
        if is_direct_media_url(trimmed, &["pdf"]) {
            return normalize_remote_pdf(trimmed, http_client, cache_root, opts).await;
        }
        if is_direct_media_url(trimmed, &["png", "jpg", "jpeg", "webp"]) {
            return normalize_remote_image(trimmed, http_client, cache_root).await;
        }
        return normalize_web_url(trimmed, http_client, cache_root).await;
    }

    // 3. Local filesystem path (file or directory)
    let path = expand_local_path(trimmed);
    if !path.exists() {
        return Err(format!("source path does not exist: {}", path.display()));
    }
    if is_sensitive_path(&path) {
        return Err(format!(
            "refusing to ingest sensitive path: {}",
            path.display()
        ));
    }
    if path.is_dir() {
        return normalize_local_directory(&path);
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "mp4" | "mkv" | "mov" | "webm" | "avi" | "m4v" => {
            normalize_local_video(&path, cache_root, opts).await
        }
        "mp3" | "wav" | "m4a" | "ogg" | "flac" | "opus" | "aac" => {
            normalize_local_audio(&path, cache_root).await
        }
        "pdf" => normalize_local_pdf(&path, cache_root, opts).await,
        "docx" => normalize_docx(&path).await,
        "epub" => normalize_epub(&path).await,
        "png" | "jpg" | "jpeg" | "webp" => normalize_local_image(&path),
        _ => normalize_local_text_file(&path, &ext),
    }
}

fn expand_local_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

pub fn is_http_url(raw: &str) -> bool {
    raw.starts_with("http://") || raw.starts_with("https://")
}

fn is_video_platform_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("youtube.com/watch")
        || lower.contains("youtu.be/")
        || lower.contains("youtube.com/shorts/")
        || lower.contains("youtube.com/live/")
        || lower.contains("vimeo.com/")
        || lower.contains("twitch.tv/videos/")
        || lower.contains("loom.com/share/")
}

fn is_direct_media_url(url: &str, exts: &[&str]) -> bool {
    let without_query = url.split('?').next().unwrap_or(url);
    let lower = without_query.to_ascii_lowercase();
    exts.iter().any(|e| lower.ends_with(&format!(".{e}")))
}

fn make_scratch_dir(cache_root: &Path, prefix: &str) -> Result<PathBuf, String> {
    let dir = cache_root
        .join("scratch")
        .join(format!("{prefix}-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).map_err(|e| format!("failed creating scratch dir: {e}"))?;
    Ok(dir)
}

/// Returns the largest byte index `<= idx` that lies on a UTF-8 char boundary in `s`.
fn floor_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Returns a guaranteed char-boundary-safe slice of `s` for `[start..end]`.
fn safe_slice(s: &str, start: usize, end: usize) -> &str {
    let s_idx = floor_char_boundary(s, start);
    let e_idx = floor_char_boundary(s, end).max(s_idx);
    &s[s_idx..e_idx]
}

/// Returns `true` if `ip` belongs to a loopback, private, link-local, metadata,
/// unspecified, broadcast, multicast, or IPv4-mapped blocked range.
pub(crate) fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.octets()[0] == 0
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            let first = v6.segments()[0];
            let is_unique_local = (first & 0xfe00) == 0xfc00; // fc00::/7
            let is_link_local = (first & 0xffc0) == 0xfe80; // fe80::/10
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_unique_local
                || is_link_local
        }
    }
}

/// Validates that `raw_url` is an external `http`/`https` URL whose host does not
/// point to loopback, private RFC1918, link-local/cloud-metadata, or ULA addresses.
pub(crate) async fn validate_external_url(raw_url: &str) -> Result<reqwest::Url, String> {
    let parsed =
        reqwest::Url::parse(raw_url).map_err(|e| format!("invalid URL `{raw_url}`: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "refusing unsupported URL scheme `{other}` for `{raw_url}`"
            ));
        }
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("URL `{raw_url}` has no host"))?;
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let lower = host_unbracketed.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower == "metadata.google.internal"
        || lower == "metadata"
    {
        return Err(format!(
            "refusing to fetch local or metadata host `{host_unbracketed}`"
        ));
    }

    if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err(format!("refusing to fetch private/blocked IP `{ip}`"));
        }
        return Ok(parsed);
    }

    let port = parsed.port_or_known_default().unwrap_or(80);
    let addrs = timeout(
        DNS_LOOKUP_TIMEOUT,
        tokio::net::lookup_host((host_unbracketed, port)),
    )
    .await
    .map_err(|_| format!("DNS lookup timed out for `{host_unbracketed}`"))?
    .map_err(|e| format!("DNS lookup failed for `{host_unbracketed}`: {e}"))?;

    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        if is_blocked_ip(addr.ip()) {
            return Err(format!(
                "refusing to fetch `{host_unbracketed}`: resolved to blocked IP `{}`",
                addr.ip()
            ));
        }
    }
    if !saw_any {
        return Err(format!(
            "DNS lookup returned no addresses for `{host_unbracketed}`"
        ));
    }
    Ok(parsed)
}

/// Fetches an external URL while validating the initial target and every HTTP redirect hop
/// against the SSRF guard.
async fn fetch_external_url(
    raw_url: &str,
    fallback_client: &reqwest::Client,
    req_timeout: Duration,
    user_agent: Option<&str>,
) -> Result<reqwest::Response, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| fallback_client.clone());

    let mut current = validate_external_url(raw_url).await?;
    for _ in 0..=MAX_HTTP_REDIRECTS {
        let mut req = client.get(current.as_str());
        if let Some(ua) = user_agent {
            req = req.header("User-Agent", ua);
        }
        let resp = timeout(req_timeout, req.send())
            .await
            .map_err(|_| format!("HTTP request timed out for {current}"))?
            .map_err(|e| format!("failed fetching {current}: {e}"))?;

        if resp.status().is_redirection() {
            let Some(location) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(format!(
                    "HTTP {} redirect missing Location header for {current}",
                    resp.status()
                ));
            };
            let next_url = current
                .join(location)
                .map_err(|e| format!("invalid redirect URL `{location}`: {e}"))?;
            current = validate_external_url(next_url.as_str()).await?;
            continue;
        }

        return Ok(resp);
    }

    Err(format!("too many HTTP redirects while fetching {raw_url}"))
}

/// Streams a `reqwest::Response` body into memory with a strict byte cap and timeout
/// to guard against OOM / slowloris responses.
async fn read_response_bytes_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
    req_timeout: Duration,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "{label} exceeds maximum allowed size ({len} bytes > {max_bytes} bytes)"
        ));
    }

    let initial_cap = resp
        .content_length()
        .map(|l| (l as usize).min(max_bytes).min(1024 * 1024))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);

    timeout(req_timeout, async {
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("failed reading {label}: {e}"))?
        {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(format!(
                    "{label} exceeds maximum allowed size ({max_bytes} bytes)"
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|_| format!("timed out reading {label}"))??;

    Ok(buf)
}

async fn read_response_text_bounded(
    resp: reqwest::Response,
    max_bytes: usize,
    req_timeout: Duration,
    label: &str,
) -> Result<String, String> {
    let bytes = read_response_bytes_bounded(resp, max_bytes, req_timeout, label).await?;
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

// ---------------------------------------------------------------------------
// 1. Live Hespa Session
// ---------------------------------------------------------------------------

fn normalize_hespa_session(store: &Store, session_id: Uuid) -> Result<NormalizedSource, String> {
    let session = store
        .get_session(session_id)
        .map_err(|e| format!("failed loading session {session_id}: {e}"))?;
    let events = store
        .replay_events(session_id, 0)
        .map_err(|e| format!("failed loading session events: {e}"))?;

    let mut transcript = String::new();
    for ev in &events {
        match &ev.payload {
            EventPayload::UserMessage { text, .. } => {
                transcript.push_str("\n## User\n");
                transcript.push_str(text.trim());
                transcript.push('\n');
            }
            EventPayload::AssistantText { text, .. } => {
                transcript.push_str("\n## Assistant\n");
                transcript.push_str(text.trim());
                transcript.push('\n');
            }
            EventPayload::ToolCall { tool_name, .. } => {
                transcript.push_str(&format!("\n- Tool called: `{tool_name}`\n"));
            }
            EventPayload::ToolResult {
                content, is_error, ..
            } => {
                if *is_error {
                    transcript.push_str(&format!(
                        "- Tool error: {}\n",
                        truncate_chars(content.trim(), 400)
                    ));
                }
            }
            EventPayload::SystemNotice { message } => {
                transcript.push_str(&format!("\n> System: {}\n", message.trim()));
            }
            _ => {}
        }
    }

    let bounded = truncate_chars(transcript.trim(), MAX_TEXT_CHARS);
    if bounded.is_empty() {
        return Err(format!(
            "session {session_id} has no text events to distill"
        ));
    }

    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Session,
        source_type: "hespa-session".to_owned(),
        slug_hint: slugify(&format!("session-{}", session.title), 52),
        title: format!("Session: {}", session.title),
        creator: "Hespa Session".to_owned(),
        source_url: format!("session:{session_id}"),
        published: session.created_at.format("%Y-%m-%d").to_string(),
        duration_label: format!("{} events", events.len()),
        description: format!("Distilled from Hespa session {}", session.id),
        transcript_source: "hespa-session".to_owned(),
        full_text: bounded,
        segments: Vec::new(),
        scratch_dirs: Vec::new(),
    })
}

// ---------------------------------------------------------------------------
// 2. Web Articles, Docs, GitHub, RSS/Atom Feeds
// ---------------------------------------------------------------------------

async fn normalize_web_url(
    url: &str,
    http_client: &reqwest::Client,
    cache_root: &Path,
) -> Result<NormalizedSource, String> {
    let fetch_url = rewrite_github_blob_to_raw(url).unwrap_or_else(|| url.to_owned());

    let resp = fetch_external_url(
        &fetch_url,
        http_client,
        HTTP_TIMEOUT,
        Some("Hespa-Playbooks/0.4 (+https://github.com/rawprogress/hespa)"),
    )
    .await?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {} while fetching {url}", resp.status()));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if content_type.contains("application/pdf") {
        let bytes = read_response_bytes_bounded(
            resp,
            MAX_MEDIA_RESPONSE_BYTES,
            HTTP_TIMEOUT,
            "PDF response",
        )
        .await?;
        let scratch = ScratchGuard::new(cache_root, "pdf")?;
        let pdf_path = scratch.path().join("source.pdf");
        fs::write(&pdf_path, &bytes).map_err(|e| format!("failed saving temp PDF: {e}"))?;
        let mut src =
            normalize_local_pdf(&pdf_path, cache_root, &SourceNormalizeOptions::default()).await?;
        src.source_url = url.to_owned();
        if let Some(dir) = scratch.into_path() {
            src.scratch_dirs.push(dir);
        }
        return Ok(src);
    }

    if content_type.starts_with("image/") {
        let ext = if content_type.contains("png") {
            "png"
        } else if content_type.contains("webp") {
            "webp"
        } else {
            "jpg"
        };
        let bytes = read_response_bytes_bounded(
            resp,
            MAX_MEDIA_RESPONSE_BYTES,
            HTTP_TIMEOUT,
            "image response",
        )
        .await?;
        let scratch = ScratchGuard::new(cache_root, "img")?;
        let img_path = scratch.path().join(format!("image.{ext}"));
        fs::write(&img_path, &bytes).map_err(|e| format!("failed saving temp image: {e}"))?;
        let mut src = normalize_local_image(&img_path)?;
        src.source_url = url.to_owned();
        if let Some(dir) = scratch.into_path() {
            src.scratch_dirs.push(dir);
        }
        return Ok(src);
    }

    let body =
        read_response_text_bounded(resp, MAX_TEXT_RESPONSE_BYTES, HTTP_TIMEOUT, "response body")
            .await?;

    // Check RSS / Atom feeds
    let trimmed_body = body.trim_start();
    if content_type.contains("xml")
        || content_type.contains("rss")
        || content_type.contains("atom")
        || trimmed_body.starts_with("<?xml")
        || trimmed_body.contains("<rss ")
        || trimmed_body.contains("<feed ")
    {
        return parse_rss_or_atom(url, &body);
    }

    // Raw Markdown or plain text (e.g. GitHub raw files, `.md`, `.txt`)
    if content_type.contains("text/plain")
        || content_type.contains("text/markdown")
        || fetch_url != url
    {
        let title = first_markdown_heading(&body).unwrap_or_else(|| title_from_url(url));
        let is_gh = url.contains("github.com") || url.contains("gist.github.com");
        return Ok(NormalizedSource {
            kind: PlaybookSourceKind::WebArticle,
            source_type: if is_gh { "github" } else { "web" }.to_owned(),
            slug_hint: slugify(&title, 52),
            title,
            creator: host_from_url(url),
            source_url: url.to_owned(),
            published: String::new(),
            duration_label: format!("{} chars", body.len()),
            description: String::new(),
            transcript_source: "native-text".to_owned(),
            full_text: truncate_chars(&body, MAX_TEXT_CHARS),
            segments: Vec::new(),
            scratch_dirs: Vec::new(),
        });
    }

    // Standard HTML web page -> clean Markdown/text
    let (title, author, text) = extract_html_article(&body, url);
    if text.trim().is_empty() {
        return Err(format!("extracted empty text from {url}"));
    }
    let is_gh = url.contains("github.com");
    Ok(NormalizedSource {
        kind: PlaybookSourceKind::WebArticle,
        source_type: if is_gh { "github" } else { "web" }.to_owned(),
        slug_hint: slugify(&title, 52),
        title,
        creator: author,
        source_url: url.to_owned(),
        published: String::new(),
        duration_label: format!("{} chars", text.len()),
        description: String::new(),
        transcript_source: "html".to_owned(),
        full_text: truncate_chars(&text, MAX_TEXT_CHARS),
        segments: Vec::new(),
        scratch_dirs: Vec::new(),
    })
}

fn rewrite_github_blob_to_raw(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))?;
    if let Some((repo_part, file_part)) = rest.split_once("/blob/") {
        return Some(format!(
            "https://raw.githubusercontent.com/{repo_part}/{file_part}"
        ));
    }
    None
}

/// Pure-Rust HTML-to-Markdown/text extractor: removes `<script>`, `<style>`, `<nav>`, `<footer>`,
/// `<noscript>`, `<svg>` and preserves headings, code blocks (with `<pre>` indentation), lists,
/// and paragraphs.
pub fn extract_html_article(html: &str, fallback_url: &str) -> (String, String, String) {
    let title = extract_tag_inner_ci(html, "title")
        .map(|s| decode_html_entities(&s).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title_from_url(fallback_url));

    let author =
        extract_meta_content(html, "author").unwrap_or_else(|| host_from_url(fallback_url));

    let stripped = strip_ignored_html_blocks(html);
    let mut clean_lines: Vec<String> = Vec::new();
    let mut normal_buf = String::with_capacity(stripped.len() / 2);
    let mut pre_buf = String::new();
    let mut pre_depth: usize = 0;
    let mut in_tag = false;
    let mut tag_buf = String::new();

    let flush_normal = |buf: &mut String, out_lines: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        let decoded = decode_html_entities(buf);
        for line in decoded.lines() {
            let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if !collapsed.is_empty() {
                out_lines.push(collapsed);
            }
        }
        buf.clear();
    };

    let flush_pre = |buf: &mut String, out_lines: &mut Vec<String>| {
        let decoded = decode_html_entities(buf);
        let raw_lines: Vec<&str> = decoded
            .lines()
            .map(|l| l.trim_end_matches([' ', '\t', '\r']))
            .collect();
        let first = raw_lines.iter().position(|l| !l.trim().is_empty());
        let last = raw_lines.iter().rposition(|l| !l.trim().is_empty());
        if let (Some(start), Some(end)) = (first, last) {
            out_lines.push("```".to_owned());
            for l in &raw_lines[start..=end] {
                out_lines.push((*l).to_owned());
            }
            out_lines.push("```".to_owned());
        }
        buf.clear();
    };

    for ch in stripped.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if ch == '>' && in_tag {
            in_tag = false;
            let t = tag_buf.trim().to_ascii_lowercase();
            let name = t.split_whitespace().next().unwrap_or("");
            match name {
                "pre" => {
                    if pre_depth == 0 {
                        flush_normal(&mut normal_buf, &mut clean_lines);
                    }
                    pre_depth += 1;
                }
                "/pre" => {
                    if pre_depth > 0 {
                        pre_depth -= 1;
                        if pre_depth == 0 {
                            flush_pre(&mut pre_buf, &mut clean_lines);
                        }
                    }
                }
                "br" | "br/" if pre_depth > 0 => {
                    pre_buf.push('\n');
                }
                _ if pre_depth > 0 => {}
                "h1" => normal_buf.push_str("\n\n# "),
                "h2" => normal_buf.push_str("\n\n## "),
                "h3" => normal_buf.push_str("\n\n### "),
                "h4" => normal_buf.push_str("\n\n#### "),
                "/h1" | "/h2" | "/h3" | "/h4" | "p" | "/p" | "div" | "/div" | "section"
                | "/section" | "article" | "/article" | "tr" | "/tr" | "br" | "br/" => {
                    normal_buf.push('\n');
                }
                "li" => normal_buf.push_str("\n- "),
                "code" | "/code" => normal_buf.push('`'),
                "td" | "th" => normal_buf.push_str(" | "),
                _ => {}
            }
            continue;
        }
        if in_tag {
            tag_buf.push(ch);
        } else if pre_depth > 0 {
            pre_buf.push(ch);
        } else {
            normal_buf.push(ch);
        }
    }

    if pre_depth > 0 {
        flush_pre(&mut pre_buf, &mut clean_lines);
    }
    flush_normal(&mut normal_buf, &mut clean_lines);

    (title, author, clean_lines.join("\n"))
}

fn strip_ignored_html_blocks(html: &str) -> String {
    let mut cur = html.to_owned();
    for tag in [
        "script", "style", "noscript", "svg", "nav", "footer", "aside",
    ] {
        cur = remove_html_tag_blocks(&cur, tag);
    }
    cur
}

fn remove_html_tag_blocks(input: &str, tag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(rel_start) = safe_slice(&lower, cursor, lower.len()).find(&open_pat) {
        let start = floor_char_boundary(input, cursor.saturating_add(rel_start));
        out.push_str(safe_slice(input, cursor, start));
        if let Some(rel_end) = safe_slice(&lower, start, lower.len()).find(&close_pat) {
            cursor = floor_char_boundary(
                input,
                start
                    .saturating_add(rel_end)
                    .saturating_add(close_pat.len()),
            );
        } else {
            cursor = input.len();
            break;
        }
    }
    if cursor < input.len() {
        out.push_str(safe_slice(input, cursor, input.len()));
    }
    out
}

fn extract_tag_inner_ci(input: &str, tag: &str) -> Option<String> {
    let lower = input.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = lower.find(&open)?;
    let gt = safe_slice(&lower, start, lower.len()).find('>')? + start + 1;
    let gt = floor_char_boundary(input, gt);
    let end = safe_slice(&lower, gt, lower.len()).find(&close)? + gt;
    Some(safe_slice(input, gt, end).to_owned())
}

fn extract_meta_content(html: &str, name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let needle = format!("name=\"{name}\"");
    let pos = lower.find(&needle)?;
    let window_end = floor_char_boundary(html, pos.saturating_add(256));
    let slice = safe_slice(html, pos, window_end);
    let c_pos = slice.to_ascii_lowercase().find("content=\"")?;
    let val_start = floor_char_boundary(slice, c_pos.saturating_add("content=\"".len()));
    let val_end = safe_slice(slice, val_start, slice.len()).find('"')? + val_start;
    let val = decode_html_entities(safe_slice(slice, val_start, val_end))
        .trim()
        .to_owned();
    if val.is_empty() { None } else { Some(val) }
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

/// Parses RSS 2.0 or Atom XML feeds (blogs, newsletters, podcast feeds) into a NormalizedSource.
pub fn parse_rss_or_atom(url: &str, xml: &str) -> Result<NormalizedSource, String> {
    let feed_title = extract_tag_inner_ci(xml, "title")
        .map(|s| strip_cdata(&decode_html_entities(&s)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title_from_url(url));

    let item_tag = if xml.contains("<entry") {
        "entry"
    } else {
        "item"
    };
    let open = format!("<{item_tag}");
    let close = format!("</{item_tag}>");

    let mut sections = Vec::new();
    let mut cursor = 0usize;
    let mut idx = 0usize;
    while let Some(rel) = safe_slice(xml, cursor, xml.len()).find(&open) {
        let start = floor_char_boundary(xml, cursor.saturating_add(rel));
        let Some(rel_end) = safe_slice(xml, start, xml.len()).find(&close) else {
            break;
        };
        let end = floor_char_boundary(
            xml,
            start.saturating_add(rel_end).saturating_add(close.len()),
        );
        let block = safe_slice(xml, start, end);
        cursor = end;
        idx += 1;
        if idx > 15 {
            break;
        }
        let item_title = extract_tag_inner_ci(block, "title")
            .map(|s| strip_cdata(&decode_html_entities(&s)))
            .unwrap_or_else(|| format!("Entry {idx}"));
        let desc = extract_tag_inner_ci(block, "content:encoded")
            .or_else(|| extract_tag_inner_ci(block, "content"))
            .or_else(|| extract_tag_inner_ci(block, "description"))
            .or_else(|| extract_tag_inner_ci(block, "summary"))
            .map(|s| {
                let raw = strip_cdata(&s);
                extract_html_article(&raw, url).2
            })
            .unwrap_or_default();
        sections.push(format!("### Entry {idx}: {item_title}\n\n{desc}"));
    }

    let combined = sections.join("\n\n---\n\n");
    if combined.trim().is_empty() {
        return Err(format!(
            "RSS/Atom feed at {url} contained no readable items"
        ));
    }

    Ok(NormalizedSource {
        kind: PlaybookSourceKind::WebArticle,
        source_type: "rss".to_owned(),
        slug_hint: slugify(&feed_title, 52),
        title: feed_title,
        creator: host_from_url(url),
        source_url: url.to_owned(),
        published: String::new(),
        duration_label: format!("{idx} feed items"),
        description: String::new(),
        transcript_source: "rss".to_owned(),
        full_text: truncate_chars(&combined, MAX_TEXT_CHARS),
        segments: Vec::new(),
        scratch_dirs: Vec::new(),
    })
}

fn strip_cdata(s: &str) -> String {
    let trimmed = s.trim();
    trimmed
        .strip_prefix("<![CDATA[")
        .and_then(|r| r.strip_suffix("]]>"))
        .unwrap_or(trimmed)
        .trim()
        .to_owned()
}

// ---------------------------------------------------------------------------
// 3. Documents (PDF, DOCX, EPUB)
// ---------------------------------------------------------------------------

async fn normalize_remote_pdf(
    url: &str,
    http_client: &reqwest::Client,
    cache_root: &Path,
    opts: &SourceNormalizeOptions,
) -> Result<NormalizedSource, String> {
    let resp = fetch_external_url(url, http_client, HTTP_TIMEOUT, None).await?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} downloading PDF {url}", resp.status()));
    }
    let bytes =
        read_response_bytes_bounded(resp, MAX_MEDIA_RESPONSE_BYTES, HTTP_TIMEOUT, "PDF response")
            .await?;
    let scratch = ScratchGuard::new(cache_root, "remote-pdf")?;
    let path = scratch.path().join("document.pdf");
    fs::write(&path, &bytes).map_err(|e| format!("failed saving temp PDF: {e}"))?;
    let mut src = normalize_local_pdf(&path, cache_root, opts).await?;
    src.title = title_from_url(url);
    src.slug_hint = slugify(&src.title, 52);
    src.source_url = url.to_owned();
    if let Some(dir) = scratch.into_path() {
        src.scratch_dirs.push(dir);
    }
    Ok(src)
}

async fn normalize_local_pdf(
    path: &Path,
    cache_root: &Path,
    opts: &SourceNormalizeOptions,
) -> Result<NormalizedSource, String> {
    if !binary_in_path("pdftotext") {
        return Err(
            "PDF text extraction requires optional `pdftotext` (Poppler) on PATH. Install poppler or convert to Markdown first."
                .to_owned(),
        );
    }
    let out = timeout(
        MEDIA_CMD_TIMEOUT,
        Command::new("pdftotext")
            .arg("-layout")
            .arg(path)
            .arg("-")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "pdftotext timed out".to_owned())?
    .map_err(|e| format!("failed running pdftotext: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("pdftotext failed: {}", stderr.trim()));
    }

    let raw_text = String::from_utf8_lossy(&out.stdout).into_owned();
    let pages: Vec<&str> = raw_text
        .split('\u{000c}')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();

    let mut scratch_guard: Option<ScratchGuard> = None;
    let mut rendered_pages: Vec<PathBuf> = Vec::new();
    if opts.vision_enabled && !opts.text_only && binary_in_path("pdftoppm") {
        let scratch = ScratchGuard::new(cache_root, "pdf-pages")?;
        let prefix = scratch.path().join("page");
        let max_pages = opts.max_frames_per_segment.clamp(1, 24).to_string();
        let render = timeout(
            MEDIA_CMD_TIMEOUT,
            Command::new("pdftoppm")
                .args(["-png", "-r", "120", "-f", "1", "-l", &max_pages])
                .arg(path)
                .arg(&prefix)
                .kill_on_drop(true)
                .output(),
        )
        .await;
        if let Ok(Ok(res)) = render
            && res.status.success()
            && let Ok(entries) = fs::read_dir(scratch.path())
        {
            let mut pngs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                })
                .collect();
            pngs.sort();
            rendered_pages = pngs;
        }
        scratch_guard = Some(scratch);
    }

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("PDF Document")
        .to_owned();

    // Group long PDFs into clean multi-page segments (~8 pages per segment)
    let mut segments = Vec::new();
    if pages.len() > 8 || !rendered_pages.is_empty() {
        let chunk_size = 8usize;
        for (i, chunk) in pages.chunks(chunk_size).enumerate() {
            let start_p = i * chunk_size + 1;
            let end_p = start_p + chunk.len() - 1;
            let mut seg_imgs = Vec::new();
            let mut seg_labels = Vec::new();
            for p_idx in start_p..=end_p {
                if let Some(img) = rendered_pages.get(p_idx - 1) {
                    seg_imgs.push(img.clone());
                    seg_labels.push(format!("p.{p_idx}"));
                }
            }
            segments.push(SourceSegment {
                index: i + 1,
                title: format!("Pages {start_p}–{end_p}"),
                range_label: format!("pp. {start_p}–{end_p}"),
                text: truncate_chars(&chunk.join("\n\n"), 24_000),
                image_paths: seg_imgs,
                image_labels: seg_labels,
            });
        }
    }

    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Document,
        source_type: "pdf".to_owned(),
        slug_hint: slugify(&title, 52),
        title,
        creator: path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Local PDF")
            .to_owned(),
        source_url: path.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: format!("{} pages", pages.len().max(1)),
        description: String::new(),
        transcript_source: if rendered_pages.is_empty() {
            "pdftotext"
        } else {
            "pdftotext+vision"
        }
        .to_owned(),
        full_text: truncate_chars(&raw_text, MAX_TEXT_CHARS),
        segments,
        scratch_dirs: scratch_guard
            .and_then(ScratchGuard::into_path)
            .into_iter()
            .collect(),
    })
}

async fn normalize_docx(path: &Path) -> Result<NormalizedSource, String> {
    if !binary_in_path("unzip") {
        return Err("DOCX extraction requires optional `unzip` on PATH.".to_owned());
    }
    let out = timeout(
        HTTP_TIMEOUT,
        Command::new("unzip")
            .args(["-p", "--"])
            .arg(path)
            .arg("word/document.xml")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "unzip timed out reading DOCX".to_owned())?
    .map_err(|e| format!("failed invoking unzip: {e}"))?;

    if !out.status.success() {
        return Err("failed extracting word/document.xml from DOCX".to_owned());
    }
    let xml = String::from_utf8_lossy(&out.stdout);
    let text = strip_xml_tags(&xml);
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Document")
        .to_owned();
    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Document,
        source_type: "docx".to_owned(),
        slug_hint: slugify(&title, 52),
        title,
        creator: "Local DOCX".to_owned(),
        source_url: path.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: format!("{} chars", text.len()),
        description: String::new(),
        transcript_source: "docx-xml".to_owned(),
        full_text: truncate_chars(&text, MAX_TEXT_CHARS),
        segments: Vec::new(),
        scratch_dirs: Vec::new(),
    })
}

async fn normalize_epub(path: &Path) -> Result<NormalizedSource, String> {
    if !binary_in_path("unzip") {
        return Err("EPUB extraction requires optional `unzip` on PATH.".to_owned());
    }
    let list = timeout(
        HTTP_TIMEOUT,
        Command::new("unzip")
            .args(["-Z1", "--"])
            .arg(path)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "unzip timed out listing EPUB".to_owned())?
    .map_err(|e| format!("failed invoking unzip: {e}"))?;

    if !list.status.success() {
        return Err("failed listing EPUB entries".to_owned());
    }
    let files: Vec<String> = String::from_utf8_lossy(&list.stdout)
        .lines()
        .filter(|f| {
            let lower = f.to_ascii_lowercase();
            lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
        })
        .map(str::to_owned)
        .collect();

    let mut chapters_text = Vec::new();
    for entry in files.iter().take(40) {
        if let Ok(Ok(out)) = timeout(
            HTTP_TIMEOUT,
            Command::new("unzip")
                .args(["-p", "--"])
                .arg(path)
                .arg(entry)
                .kill_on_drop(true)
                .output(),
        )
        .await
            && out.status.success()
        {
            let html = String::from_utf8_lossy(&out.stdout);
            let (_, _, txt) = extract_html_article(&html, entry);
            if !txt.trim().is_empty() {
                chapters_text.push(txt);
            }
        }
    }

    let combined = chapters_text.join("\n\n---\n\n");
    if combined.trim().is_empty() {
        return Err("no readable HTML chapters found in EPUB".to_owned());
    }
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("EPUB Book")
        .to_owned();
    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Document,
        source_type: "epub".to_owned(),
        slug_hint: slugify(&title, 52),
        title,
        creator: "Local EPUB".to_owned(),
        source_url: path.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: format!("{} sections", chapters_text.len()),
        description: String::new(),
        transcript_source: "epub-xhtml".to_owned(),
        full_text: truncate_chars(&combined, MAX_TEXT_CHARS),
        segments: Vec::new(),
        scratch_dirs: Vec::new(),
    })
}

fn strip_xml_tags(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() / 2);
    let mut in_tag = false;
    let mut tag_name = String::new();
    for ch in xml.chars() {
        if ch == '<' {
            in_tag = true;
            tag_name.clear();
            continue;
        }
        if ch == '>' && in_tag {
            in_tag = false;
            if tag_name.starts_with("/w:p") || tag_name.starts_with("w:br") {
                out.push('\n');
            }
            continue;
        }
        if in_tag {
            tag_name.push(ch);
        } else {
            out.push(ch);
        }
    }
    decode_html_entities(&out)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// 4. Audio & Podcasts
// ---------------------------------------------------------------------------

async fn normalize_remote_audio(
    url: &str,
    http_client: &reqwest::Client,
    cache_root: &Path,
) -> Result<NormalizedSource, String> {
    let resp = fetch_external_url(url, http_client, MEDIA_CMD_TIMEOUT, None).await?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} downloading audio {url}", resp.status()));
    }
    let bytes = read_response_bytes_bounded(
        resp,
        MAX_MEDIA_RESPONSE_BYTES,
        MEDIA_CMD_TIMEOUT,
        "audio response",
    )
    .await?;
    let scratch = ScratchGuard::new(cache_root, "remote-audio")?;
    let ext = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('.')
        .next()
        .unwrap_or("mp3");
    let audio_path = scratch.path().join(format!("audio.{ext}"));
    fs::write(&audio_path, &bytes).map_err(|e| format!("failed saving temp audio: {e}"))?;
    let mut src = normalize_local_audio(&audio_path, cache_root).await?;
    src.title = title_from_url(url);
    src.slug_hint = slugify(&src.title, 52);
    src.source_url = url.to_owned();
    src.source_type = "podcast".to_owned();
    if let Some(dir) = scratch.into_path() {
        src.scratch_dirs.push(dir);
    }
    Ok(src)
}

async fn normalize_local_audio(path: &Path, cache_root: &Path) -> Result<NormalizedSource, String> {
    let whisper_bin = if binary_in_path("whisper-cli") {
        "whisper-cli"
    } else if binary_in_path("whisper") {
        "whisper"
    } else {
        return Err(
            "Audio transcription requires optional `whisper-cli` (whisper.cpp) or `whisper` on PATH."
                .to_owned(),
        );
    };
    let scratch = ScratchGuard::new(cache_root, "audio")?;
    let transcript = transcribe_with_whisper(whisper_bin, path, scratch.path()).await?;
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Audio Recording")
        .to_owned();

    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Audio,
        source_type: path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("audio")
            .to_ascii_lowercase(),
        slug_hint: slugify(&title, 52),
        title,
        creator: "Audio".to_owned(),
        source_url: path.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: String::new(),
        description: String::new(),
        transcript_source: whisper_bin.to_owned(),
        full_text: truncate_chars(&transcript, MAX_TEXT_CHARS),
        segments: Vec::new(),
        scratch_dirs: scratch.into_path().into_iter().collect(),
    })
}

async fn transcribe_with_whisper(
    whisper_bin: &str,
    media_path: &Path,
    scratch: &Path,
) -> Result<String, String> {
    // Transcode to 16 kHz mono WAV if ffmpeg is available (required by whisper-cli).
    let input_for_whisper = if binary_in_path("ffmpeg") {
        let wav = scratch.join("audio_16k.wav");
        let conv = timeout(
            MEDIA_CMD_TIMEOUT,
            Command::new("ffmpeg")
                .args(["-y", "-i"])
                .arg(media_path)
                .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
                .arg(&wav)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| "ffmpeg audio transcode timed out".to_owned())?
        .map_err(|e| format!("ffmpeg failed: {e}"))?;
        if conv.status.success() && wav.is_file() {
            wav
        } else {
            media_path.to_path_buf()
        }
    } else {
        media_path.to_path_buf()
    };

    let mut cmd = Command::new(whisper_bin);
    if whisper_bin == "whisper-cli" {
        if let Ok(model) = std::env::var("HESPA_WHISPER_MODEL")
            && !model.trim().is_empty()
        {
            cmd.args(["-m", model.trim()]);
        }
        cmd.arg("-f").arg(&input_for_whisper);
    } else {
        cmd.arg(&input_for_whisper)
            .args(["--output_format", "txt", "--output_dir"])
            .arg(scratch);
    }
    cmd.kill_on_drop(true);

    let out = timeout(MEDIA_CMD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("{whisper_bin} timed out"))?
        .map_err(|e| format!("failed running {whisper_bin}: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{whisper_bin} failed: {}", stderr.trim()));
    }

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !stdout.is_empty() {
        return Ok(stdout);
    }
    // Check generated `.txt` file for openai-whisper CLI
    if let Ok(entries) = fs::read_dir(scratch) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("txt"))
                && let Ok(txt) = fs::read_to_string(&p)
                && !txt.trim().is_empty()
            {
                return Ok(txt);
            }
        }
    }
    Err(format!("{whisper_bin} produced empty transcript"))
}

// ---------------------------------------------------------------------------
// 5. Video (Online URLs via yt-dlp + Local Video Files via ffmpeg)
// ---------------------------------------------------------------------------

async fn normalize_online_video(
    url: &str,
    cache_root: &Path,
    opts: &SourceNormalizeOptions,
) -> Result<NormalizedSource, String> {
    validate_external_url(url).await?;
    if !binary_in_path("yt-dlp") {
        return Err(
            "Online video ingestion requires optional `yt-dlp` on PATH. Install yt-dlp (e.g. `brew install yt-dlp`) to ingest YouTube/Vimeo/Loom/Twitch videos."
                .to_owned(),
        );
    }
    let scratch = ScratchGuard::new(cache_root, "video")?;

    // 1. Dump JSON metadata (title, channel, duration, description, chapters)
    let meta_out = timeout(
        HTTP_TIMEOUT,
        Command::new("yt-dlp")
            .args([
                "--dump-single-json",
                "--no-playlist",
                "--no-warnings",
                "--",
                url,
            ])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "yt-dlp metadata fetch timed out".to_owned())?
    .map_err(|e| format!("failed invoking yt-dlp: {e}"))?;

    if !meta_out.status.success() {
        let stderr = String::from_utf8_lossy(&meta_out.stderr);
        return Err(format!("yt-dlp metadata failed: {}", stderr.trim()));
    }

    let meta: serde_json::Value = serde_json::from_slice(&meta_out.stdout)
        .map_err(|e| format!("invalid yt-dlp JSON metadata: {e}"))?;

    let title = meta["title"].as_str().unwrap_or("Online Video").to_owned();
    let creator = meta["uploader"]
        .as_str()
        .or_else(|| meta["channel"].as_str())
        .unwrap_or("Unknown")
        .to_owned();
    let video_id = meta["id"].as_str().unwrap_or("vid").to_owned();
    let duration_sec = meta["duration"].as_f64().unwrap_or(0.0);
    let published = meta["upload_date"].as_str().unwrap_or("").to_owned();
    let description = meta["description"].as_str().unwrap_or("").to_owned();

    // 2. Fetch subtitles/captions (prefer manual, fallback auto-subs)
    let sub_template = scratch.path().join("subs.%(ext)s");
    let _ = timeout(
        Duration::from_secs(60),
        Command::new("yt-dlp")
            .args([
                "--skip-download",
                "--no-playlist",
                "--write-sub",
                "--write-auto-sub",
                "--sub-lang",
                "en,de",
                "--sub-format",
                "vtt",
                "-o",
            ])
            .arg(&sub_template)
            .arg("--")
            .arg(url)
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let mut transcript = read_vtt_transcript(scratch.path()).unwrap_or_default();
    let mut transcript_source = if !transcript.is_empty() {
        "captions".to_owned()
    } else {
        "none".to_owned()
    };

    // 3. Download video only if Vision keyframes are requested or we need Whisper fallback
    let need_video = (opts.vision_enabled && !opts.text_only && binary_in_path("ffmpeg"))
        || (transcript.is_empty() && (binary_in_path("whisper-cli") || binary_in_path("whisper")));

    let mut video_file: Option<PathBuf> = None;
    if need_video {
        let out_tpl = scratch.path().join("video.%(ext)s");
        let dl = timeout(
            MEDIA_CMD_TIMEOUT,
            Command::new("yt-dlp")
                .args([
                    "--no-playlist",
                    "-f",
                    "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/best[height<=1080]/best",
                    "--merge-output-format",
                    "mp4",
                    "-o",
                ])
                .arg(&out_tpl)
                .arg("--")
                .arg(url)
                .kill_on_drop(true)
                .output(),
        )
        .await;
        if let Ok(Ok(res)) = dl
            && res.status.success()
        {
            video_file = find_downloaded_video(scratch.path());
        }
    }

    if transcript.is_empty()
        && let Some(ref vf) = video_file
    {
        let wb = if binary_in_path("whisper-cli") {
            Some("whisper-cli")
        } else if binary_in_path("whisper") {
            Some("whisper")
        } else {
            None
        };
        if let Some(bin) = wb
            && let Ok(tx) = transcribe_with_whisper(bin, vf, scratch.path()).await
        {
            transcript = tx;
            transcript_source = bin.to_owned();
        }
    }

    // 4. Build chapters from official metadata or uniform 7-min chunks
    let raw_chapters = parse_yt_chapters(&meta, duration_sec);
    let mut segments = Vec::new();
    for (i, (ch_title, start_s, end_s)) in raw_chapters.into_iter().enumerate() {
        let mut image_paths = Vec::new();
        let mut image_labels = Vec::new();
        if opts.vision_enabled
            && !opts.text_only
            && let Some(ref vf) = video_file
            && binary_in_path("ffmpeg")
        {
            let frames = extract_video_keyframes(
                vf,
                &scratch.path().join(format!("frames_ch{}", i + 1)),
                start_s,
                end_s,
                opts.max_frames_per_segment,
                opts.max_frame_width,
            )
            .await;
            for (lbl, fp) in frames {
                image_labels.push(lbl);
                image_paths.push(fp);
            }
        }
        segments.push(SourceSegment {
            index: i + 1,
            title: ch_title,
            range_label: format!("{} – {}", fmt_ts(start_s), fmt_ts(end_s)),
            text: String::new(),
            image_paths,
            image_labels,
        });
    }

    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Video,
        source_type: "youtube".to_owned(),
        slug_hint: format!("{}_{}", slugify(&title, 44), slugify(&video_id, 12)),
        title,
        creator,
        source_url: url.to_owned(),
        published,
        duration_label: fmt_ts(duration_sec),
        description,
        transcript_source,
        full_text: truncate_chars(&transcript, MAX_TEXT_CHARS),
        segments,
        scratch_dirs: scratch.into_path().into_iter().collect(),
    })
}

async fn normalize_local_video(
    path: &Path,
    cache_root: &Path,
    opts: &SourceNormalizeOptions,
) -> Result<NormalizedSource, String> {
    if !binary_in_path("ffmpeg") {
        return Err("Local video ingestion requires optional `ffmpeg` on PATH.".to_owned());
    }
    let scratch = ScratchGuard::new(cache_root, "local-video")?;

    let mut transcript = String::new();
    let mut transcript_source = "none".to_owned();
    let wb = if binary_in_path("whisper-cli") {
        Some("whisper-cli")
    } else if binary_in_path("whisper") {
        Some("whisper")
    } else {
        None
    };
    if let Some(bin) = wb
        && let Ok(tx) = transcribe_with_whisper(bin, path, scratch.path()).await
    {
        transcript = tx;
        transcript_source = bin.to_owned();
    }

    let duration_sec = probe_media_duration(path).await.unwrap_or(600.0);
    let chunks = uniform_chapter_chunks(duration_sec);
    let mut segments = Vec::new();
    for (i, (ch_title, start_s, end_s)) in chunks.into_iter().enumerate() {
        let mut image_paths = Vec::new();
        let mut image_labels = Vec::new();
        if opts.vision_enabled && !opts.text_only {
            let frames = extract_video_keyframes(
                path,
                &scratch.path().join(format!("frames_ch{}", i + 1)),
                start_s,
                end_s,
                opts.max_frames_per_segment,
                opts.max_frame_width,
            )
            .await;
            for (lbl, fp) in frames {
                image_labels.push(lbl);
                image_paths.push(fp);
            }
        }
        segments.push(SourceSegment {
            index: i + 1,
            title: ch_title,
            range_label: format!("{} – {}", fmt_ts(start_s), fmt_ts(end_s)),
            text: String::new(),
            image_paths,
            image_labels,
        });
    }

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Local Video")
        .to_owned();

    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Video,
        source_type: "local-video".to_owned(),
        slug_hint: slugify(&title, 52),
        title,
        creator: "Local Video".to_owned(),
        source_url: path.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: fmt_ts(duration_sec),
        description: String::new(),
        transcript_source,
        full_text: truncate_chars(&transcript, MAX_TEXT_CHARS),
        segments,
        scratch_dirs: scratch.into_path().into_iter().collect(),
    })
}

async fn probe_media_duration(path: &Path) -> Option<f64> {
    if !binary_in_path("ffprobe") {
        return None;
    }
    let out = timeout(
        Duration::from_secs(15),
        Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=noprint_wrappers=1:nokey=1",
            ])
            .arg(path)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .ok()
}

async fn extract_video_keyframes(
    video_path: &Path,
    out_dir: &Path,
    start_sec: f64,
    end_sec: f64,
    max_frames: u32,
    max_width: u32,
) -> Vec<(String, PathBuf)> {
    let _ = fs::create_dir_all(out_dir);
    let count = max_frames.clamp(1, 16);
    let span = (end_sec - start_sec).max(1.0);
    let step = span / f64::from(count + 1);
    let width = max_width.clamp(512, 1600);

    let mut pairs = Vec::new();
    for i in 1..=count {
        let ts = start_sec + step * f64::from(i);
        let out_jpg = out_dir.join(format!("frame_{i:02}.jpg"));
        let res = timeout(
            Duration::from_secs(30),
            Command::new("ffmpeg")
                .args(["-y", "-ss", &format!("{ts:.2}"), "-i"])
                .arg(video_path)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    &format!("scale='min({width},iw)':-2"),
                    "-q:v",
                    "3",
                ])
                .arg(&out_jpg)
                .kill_on_drop(true)
                .output(),
        )
        .await;
        if let Ok(Ok(o)) = res
            && o.status.success()
            && out_jpg.is_file()
        {
            pairs.push((fmt_ts(ts), out_jpg));
        }
    }
    pairs
}

fn parse_yt_chapters(meta: &serde_json::Value, duration_sec: f64) -> Vec<(String, f64, f64)> {
    if let Some(arr) = meta["chapters"].as_array()
        && !arr.is_empty()
    {
        let mut out = Vec::new();
        for ch in arr {
            let title = ch["title"].as_str().unwrap_or("Section").trim().to_owned();
            let s = ch["start_time"].as_f64().unwrap_or(0.0);
            let e = ch["end_time"].as_f64().unwrap_or(s + 240.0);
            if e > s + 10.0 {
                out.push((title, s, e));
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    uniform_chapter_chunks(duration_sec)
}

fn uniform_chapter_chunks(duration_sec: f64) -> Vec<(String, f64, f64)> {
    let total = if duration_sec > 0.0 {
        duration_sec
    } else {
        600.0
    };
    let mut out = Vec::new();
    let mut start = 0.0;
    let mut idx = 1usize;
    while start < total {
        let end = (start + DEFAULT_SEGMENT_SECS).min(total);
        out.push((
            format!("Section {idx} ({}–{})", fmt_ts(start), fmt_ts(end)),
            start,
            end,
        ));
        start = end;
        idx += 1;
    }
    out
}

fn read_vtt_transcript(dir: &Path) -> Option<String> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("vtt"))
            && let Ok(raw) = fs::read_to_string(&p)
        {
            let mut out = Vec::new();
            let mut last = String::new();
            let mut cur_ts = String::new();
            for line in raw.lines() {
                let l = line.trim();
                if l.is_empty()
                    || l.starts_with("WEBVTT")
                    || l.starts_with("Kind:")
                    || l.starts_with("Language:")
                {
                    continue;
                }
                if l.contains("-->") {
                    cur_ts = l
                        .split("-->")
                        .next()
                        .unwrap_or("")
                        .trim()
                        .split('.')
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    continue;
                }
                let cleaned = strip_xml_tags(l);
                if !cleaned.is_empty() && cleaned != last {
                    if cur_ts.is_empty() {
                        out.push(cleaned.clone());
                    } else {
                        out.push(format!("[{cur_ts}] {cleaned}"));
                    }
                    last = cleaned;
                }
            }
            if !out.is_empty() {
                return Some(out.join("\n"));
            }
        }
    }
    None
}

fn find_downloaded_video(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let p = e.path();
        if let Some(ext) = p.extension().and_then(|x| x.to_str())
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "mp4" | "mkv" | "webm" | "mov"
            )
        {
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 6. Images, Local Codebases, Plain Text / Markdown / Code Files
// ---------------------------------------------------------------------------

async fn normalize_remote_image(
    url: &str,
    http_client: &reqwest::Client,
    cache_root: &Path,
) -> Result<NormalizedSource, String> {
    let resp = fetch_external_url(url, http_client, HTTP_TIMEOUT, None).await?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} downloading image {url}", resp.status()));
    }
    let bytes = read_response_bytes_bounded(
        resp,
        MAX_MEDIA_RESPONSE_BYTES,
        HTTP_TIMEOUT,
        "image response",
    )
    .await?;
    let scratch = ScratchGuard::new(cache_root, "remote-img")?;
    let ext = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('.')
        .next()
        .unwrap_or("png");
    let path = scratch.path().join(format!("image.{ext}"));
    fs::write(&path, &bytes).map_err(|e| format!("failed saving temp image: {e}"))?;
    let mut src = normalize_local_image(&path)?;
    src.title = title_from_url(url);
    src.slug_hint = slugify(&src.title, 52);
    src.source_url = url.to_owned();
    if let Some(dir) = scratch.into_path() {
        src.scratch_dirs.push(dir);
    }
    Ok(src)
}

fn normalize_local_image(path: &Path) -> Result<NormalizedSource, String> {
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Visual Reference")
        .to_owned();
    let label = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image")
        .to_owned();
    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Image,
        source_type: path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("image")
            .to_ascii_lowercase(),
        slug_hint: slugify(&title, 52),
        title: title.clone(),
        creator: "Visual Reference".to_owned(),
        source_url: path.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: "1 image".to_owned(),
        description: format!("Visual source: {label}"),
        transcript_source: "vision-only".to_owned(),
        full_text: format!("Visual image source `{label}` attached for inspection."),
        segments: vec![SourceSegment {
            index: 1,
            title,
            range_label: label.clone(),
            text: String::new(),
            image_paths: vec![path.to_path_buf()],
            image_labels: vec![label],
        }],
        scratch_dirs: Vec::new(),
    })
}

fn normalize_local_text_file(path: &Path, ext: &str) -> Result<NormalizedSource, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed reading {}: {e}", path.display()))?;
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return Err(format!(
            "cannot ingest binary file `{}` as plain text",
            path.display()
        ));
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let title = first_markdown_heading(&text).unwrap_or_else(|| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Document")
            .to_owned()
    });
    Ok(NormalizedSource {
        kind: PlaybookSourceKind::TextFile,
        source_type: if ext.is_empty() { "text" } else { ext }.to_owned(),
        slug_hint: slugify(&title, 52),
        title,
        creator: path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Local File")
            .to_owned(),
        source_url: path.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: format!("{} chars", text.len()),
        description: String::new(),
        transcript_source: "native-text".to_owned(),
        full_text: truncate_chars(&text, MAX_TEXT_CHARS),
        segments: Vec::new(),
        scratch_dirs: Vec::new(),
    })
}

/// Normalizes a local directory: either an image gallery (if predominantly images) or a bounded codebase excerpt.
fn normalize_local_directory(dir: &Path) -> Result<NormalizedSource, String> {
    let mut files = Vec::new();
    let mut images = Vec::new();
    collect_safe_dir_files(dir, dir, &mut files, &mut images, 0);

    let title = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Directory")
        .to_owned();

    // If directory only contains images, treat it as a multi-image Visual source
    if files.is_empty() && !images.is_empty() {
        images.sort();
        images.truncate(12);
        let labels: Vec<String> = images
            .iter()
            .map(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("img")
                    .to_owned()
            })
            .collect();
        return Ok(NormalizedSource {
            kind: PlaybookSourceKind::Image,
            source_type: "image-set".to_owned(),
            slug_hint: slugify(&title, 52),
            title: title.clone(),
            creator: "Image Folder".to_owned(),
            source_url: dir.to_string_lossy().into_owned(),
            published: String::new(),
            duration_label: format!("{} images", images.len()),
            description: format!("Visual reference set from {}", dir.display()),
            transcript_source: "vision-only".to_owned(),
            full_text: format!("{} reference images attached.", images.len()),
            segments: vec![SourceSegment {
                index: 1,
                title,
                range_label: format!("{} images", images.len()),
                text: String::new(),
                image_paths: images,
                image_labels: labels,
            }],
            scratch_dirs: Vec::new(),
        });
    }

    if files.is_empty() {
        return Err(format!(
            "no readable source files found under {}",
            dir.display()
        ));
    }

    // Prioritize README / docs / config files first
    files.sort_by(|a, b| {
        let score = |p: &Path| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name.starts_with("readme") {
                0
            } else if matches!(
                name.as_str(),
                "cargo.toml" | "package.json" | "pyproject.toml" | "agents.md" | "contributing.md"
            ) {
                1
            } else {
                2
            }
        };
        score(a).cmp(&score(b)).then_with(|| a.cmp(b))
    });

    let mut out = String::new();
    let mut used_bytes = 0usize;
    let mut included = 0usize;

    for f in files.into_iter().take(MAX_CODEBASE_FILES) {
        if used_bytes >= MAX_CODEBASE_BYTES {
            break;
        }
        let Ok(bytes) = fs::read(&f) else {
            continue;
        };
        if bytes.iter().take(4096).any(|&b| b == 0) {
            continue;
        }
        let rel = f
            .strip_prefix(dir)
            .unwrap_or(&f)
            .to_string_lossy()
            .into_owned();
        let remaining = MAX_CODEBASE_BYTES.saturating_sub(used_bytes);
        let snippet = truncate_chars(&String::from_utf8_lossy(&bytes), remaining.min(12_000));
        out.push_str(&format!("\n### File: `{rel}`\n```\n{snippet}\n```\n"));
        used_bytes = used_bytes.saturating_add(snippet.len());
        included += 1;
    }

    Ok(NormalizedSource {
        kind: PlaybookSourceKind::Codebase,
        source_type: "codebase".to_owned(),
        slug_hint: slugify(&title, 52),
        title: format!("Codebase: {title}"),
        creator: "Local Repository".to_owned(),
        source_url: dir.to_string_lossy().into_owned(),
        published: String::new(),
        duration_label: format!("{included} files"),
        description: format!("Bounded architecture/code excerpt from {}", dir.display()),
        transcript_source: "codebase".to_owned(),
        full_text: out,
        segments: Vec::new(),
        scratch_dirs: Vec::new(),
    })
}

fn collect_safe_dir_files(
    root: &Path,
    dir: &Path,
    text_files: &mut Vec<PathBuf>,
    image_files: &mut Vec<PathBuf>,
    depth: usize,
) {
    if depth > 5 || text_files.len() >= 120 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let rel = p.strip_prefix(root).unwrap_or(&p);
        if is_sensitive_path(rel) {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if matches!(
                name,
                ".git"
                    | "target"
                    | "node_modules"
                    | "dist"
                    | "build"
                    | ".next"
                    | "__pycache__"
                    | ".venv"
                    | "venv"
                    | ".hespa-worktrees"
                    | ".cache"
            ) {
                continue;
            }
            collect_safe_dir_files(root, &p, text_files, image_files, depth + 1);
            continue;
        }
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            image_files.push(p);
        } else if matches!(
            ext.as_str(),
            "md" | "txt"
                | "rs"
                | "ts"
                | "tsx"
                | "js"
                | "jsx"
                | "py"
                | "go"
                | "cs"
                | "cpp"
                | "c"
                | "h"
                | "hpp"
                | "java"
                | "kt"
                | "swift"
                | "toml"
                | "yaml"
                | "yml"
                | "json"
                | "sql"
                | "sh"
                | "glsl"
                | "hlsl"
                | "wgsl"
        ) {
            text_files.push(p);
        }
    }
}

fn first_markdown_heading(text: &str) -> Option<String> {
    text.lines()
        .find(|l| l.trim_start().starts_with("# "))
        .map(|l| l.trim_start().trim_start_matches("# ").trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn host_from_url(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("web")
        .to_owned()
}

fn title_from_url(url: &str) -> String {
    let clean = url.split('?').next().unwrap_or(url).trim_end_matches('/');
    let tail = clean.rsplit('/').next().unwrap_or("source");
    if tail.is_empty() || tail.contains("://") {
        host_from_url(url)
    } else {
        tail.replace(['-', '_'], " ")
    }
}

pub fn fmt_ts(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_extractor_strips_scripts_and_keeps_headings_and_code() {
        let html = r#"<!doctype html>
<html>
<head>
  <title>Async Rust Guide</title>
  <meta name="author" content="Ada Lovelace">
  <style>body { color: red; }</style>
</head>
<body>
  <nav>Menu Home About</nav>
  <article>
    <h1>Zero-Copy Buffers</h1>
    <p>Use <code>Bytes</code> to share slices safely.</p>
    <pre>let b = Bytes::from_static(b"ok");</pre>
  </article>
  <script>alert("noise");</script>
</body>
</html>"#;
        let (title, author, text) = extract_html_article(html, "https://example.com/guide");
        assert_eq!(title, "Async Rust Guide");
        assert_eq!(author, "Ada Lovelace");
        assert!(text.contains("# Zero-Copy Buffers"));
        assert!(text.contains("`Bytes`"));
        assert!(!text.contains("alert"));
        assert!(!text.contains("Menu Home"));
    }

    #[test]
    fn rss_feed_parser_extracts_entries_cleanly() {
        let xml = r#"<?xml version="1.0"?>
<rss version="2.0"><channel>
  <title>Systems Engineering Podcast</title>
  <item>
    <title>Lock-Free Queues</title>
    <description><![CDATA[<p>Ring buffers and memory ordering.</p>]]></description>
  </item>
</channel></rss>"#;
        let src = parse_rss_or_atom("https://example.com/feed.xml", xml).unwrap();
        assert_eq!(src.title, "Systems Engineering Podcast");
        assert_eq!(src.source_type, "rss");
        assert!(src.full_text.contains("Lock-Free Queues"));
        assert!(src.full_text.contains("Ring buffers"));
    }

    #[test]
    fn codebase_normalizer_respects_sensitive_blocklist_and_reads_sources() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("README.md"),
            "# Sample Crate\nFast router.\n",
        )
        .unwrap();
        fs::write(tmp.path().join(".env"), "SECRET_KEY=do_not_leak\n").unwrap();
        fs::create_dir_all(tmp.path().join("src")).unwrap();
        fs::write(tmp.path().join("src/lib.rs"), "pub fn ping() -> u8 { 1 }\n").unwrap();

        let src = normalize_local_directory(tmp.path()).unwrap();
        assert_eq!(src.kind, PlaybookSourceKind::Codebase);
        assert!(src.full_text.contains("Sample Crate"));
        assert!(src.full_text.contains("pub fn ping"));
        assert!(!src.full_text.contains("SECRET_KEY"));
    }

    #[test]
    fn image_folder_normalizes_as_visual_source() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("arch.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        let src = normalize_local_directory(tmp.path()).unwrap();
        assert_eq!(src.kind, PlaybookSourceKind::Image);
        assert_eq!(src.segments.len(), 1);
        assert_eq!(src.segments[0].image_paths.len(), 1);
    }

    #[test]
    fn github_blob_rewrites_to_raw_url() {
        assert_eq!(
            rewrite_github_blob_to_raw("https://github.com/org/repo/blob/main/docs/guide.md")
                .as_deref(),
            Some("https://raw.githubusercontent.com/org/repo/main/docs/guide.md")
        );
    }

    #[test]
    fn extract_meta_content_never_panics_on_multibyte_utf8_at_byte_256() {
        // Place a 2-byte German umlaut `ü` (0xC3 0xBC) directly straddling byte 256 after `name="author"`,
        // and a second case with a 4-byte emoji `🚀` straddling byte 256.
        let prefix = r#"<meta name="author" content="Jürgen Müller" data-pad=""#;
        let pad_len = 255usize.saturating_sub(prefix.len());
        let html_umlaut = format!(
            "<html><head>{prefix}{}ü\" /></head><body><p>Hallo Welt</p></body></html>",
            "a".repeat(pad_len)
        );
        let (_, author, _) = extract_html_article(&html_umlaut, "https://example.com/de");
        assert_eq!(author, "Jürgen Müller");

        // Place a 4-byte emoji `🚀` starting at byte 254 after `name="author"` (spans 254..258).
        let pad_emoji = 254usize.saturating_sub(prefix.len());
        let html_emoji = format!(
            "<html><head>{prefix}{}🚀\" /></head><body><p>Emoji test</p></body></html>",
            "b".repeat(pad_emoji)
        );
        let (_, author2, _) = extract_html_article(&html_emoji, "https://example.com/emoji");
        assert_eq!(author2, "Jürgen Müller");
    }

    #[test]
    fn html_extractor_preserves_pre_block_whitespace_and_indentation() {
        let html = r#"<html><head><title>Code Sample</title></head><body>
<h1>Example</h1>
<p>  Multiple   spaces   collapse   outside pre.  </p>
<pre><code>fn demo() {
    if true {
        println!("indented");
    }
}</code></pre>
</body></html>"#;
        let (_, _, text) = extract_html_article(html, "https://example.com/code");
        assert!(text.contains("Multiple spaces collapse outside pre."));
        assert!(text.contains(
            "```\nfn demo() {\n    if true {\n        println!(\"indented\");\n    }\n}\n```"
        ));
    }

    #[tokio::test]
    async fn ssrf_guard_blocks_private_loopback_metadata_and_allows_public_ips() {
        use std::net::{Ipv4Addr, Ipv6Addr};

        // Blocked IPv4 ranges
        for ip in [
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(127, 255, 255, 254)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 31, 255, 254)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
            IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
        ] {
            assert!(is_blocked_ip(ip), "expected {ip} to be blocked");
        }

        // Blocked IPv6 ranges (loopback, ULA fc00::/7, link-local fe80::/10, IPv4-mapped loopback)
        for ip in [
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6("fc00::1".parse().unwrap()),
            IpAddr::V6("fd12:3456::1".parse().unwrap()),
            IpAddr::V6("fe80::1".parse().unwrap()),
            IpAddr::V6("::ffff:127.0.0.1".parse().unwrap()),
            IpAddr::V6("::ffff:169.254.169.254".parse().unwrap()),
        ] {
            assert!(is_blocked_ip(ip), "expected {ip} to be blocked");
        }

        // Public IPs must be allowed
        assert!(!is_blocked_ip(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
        assert!(!is_blocked_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
        assert!(!is_blocked_ip(IpAddr::V6(
            "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
        )));

        // URL validation rejects private/local/metadata/non-http URLs and allows public IP URLs
        for bad in [
            "http://127.0.0.1:7420/ws",
            "http://[::1]:7420/mcp",
            "http://localhost:8080/admin",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.5/internal",
            "http://172.16.10.2/internal",
            "http://192.168.1.10/secret",
            "http://[fc00::1]/secret",
            "http://[fe80::1]/secret",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_external_url(bad).await.is_err(),
                "expected SSRF guard to reject {bad}"
            );
        }

        assert!(
            validate_external_url("https://93.184.216.34/page")
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn read_response_bytes_bounded_enforces_hard_cap() {
        use axum::Router;
        use axum::routing::get;
        use tokio::net::TcpListener;

        let app = Router::new()
            .route("/small", get(|| async { "hello bounded world" }))
            .route("/large", get(|| async { "x".repeat(4096) }))
            .route(
                "/chunked-large",
                get(|| async {
                    let chunks: Vec<Result<String, std::io::Error>> =
                        (0..10).map(|_| Ok("y".repeat(256))).collect();
                    axum::body::Body::from_stream(futures_util::stream::iter(chunks))
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let small_resp = client
            .get(format!("http://{addr}/small"))
            .send()
            .await
            .unwrap();
        let ok_bytes = read_response_bytes_bounded(small_resp, 1024, HTTP_TIMEOUT, "test")
            .await
            .unwrap();
        assert_eq!(ok_bytes, b"hello bounded world");

        let large_resp = client
            .get(format!("http://{addr}/large"))
            .send()
            .await
            .unwrap();
        let err = read_response_bytes_bounded(large_resp, 1024, HTTP_TIMEOUT, "test")
            .await
            .unwrap_err();
        assert!(err.contains("exceeds maximum allowed size"));

        // Chunked response with no Content-Length header must also be rejected mid-stream.
        let chunked_resp = client
            .get(format!("http://{addr}/chunked-large"))
            .send()
            .await
            .unwrap();
        assert!(chunked_resp.content_length().is_none());
        let chunked_err = read_response_bytes_bounded(chunked_resp, 1024, HTTP_TIMEOUT, "chunked")
            .await
            .unwrap_err();
        assert!(chunked_err.contains("exceeds maximum allowed size"));

        server.abort();
    }

    #[test]
    fn scratch_guard_cleans_up_on_drop_and_chained_cleanup_removes_all() {
        let tmp = tempfile::tempdir().unwrap();
        let leaked_path: PathBuf;
        {
            let guard = ScratchGuard::new(tmp.path(), "drop-test").unwrap();
            leaked_path = guard.path().to_path_buf();
            assert!(leaked_path.is_dir());
        }
        assert!(
            !leaked_path.exists(),
            "ScratchGuard should remove directory on early error drop"
        );

        let g1 = ScratchGuard::new(tmp.path(), "outer").unwrap();
        let g2 = ScratchGuard::new(tmp.path(), "inner").unwrap();
        let p1 = g1.into_path().unwrap();
        let p2 = g2.into_path().unwrap();
        assert!(p1.is_dir() && p2.is_dir());

        let src = NormalizedSource {
            kind: PlaybookSourceKind::Document,
            source_type: "pdf".to_owned(),
            slug_hint: "test".to_owned(),
            title: "Test".to_owned(),
            creator: "Test".to_owned(),
            source_url: "https://example.com/a.pdf".to_owned(),
            published: String::new(),
            duration_label: String::new(),
            description: String::new(),
            transcript_source: String::new(),
            full_text: String::new(),
            segments: Vec::new(),
            scratch_dirs: vec![p1.clone(), p2.clone()],
        };
        src.cleanup_scratch();
        assert!(!p1.exists());
        assert!(!p2.exists());
    }
}
