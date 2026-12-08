//! System clipboard reader and Finder drag-and-drop / shell-escaped file path parser.
//!
//! Uses pure stdlib `std::process::Command` with zero extra crate dependencies:
//! - macOS: `osascript` (copied Finder files via `«class furl»`, clipboard images via `PNGf`/`TIFF`)
//!   and `pbpaste` (plain text or file path lists).
//! - Linux: `wl-paste` / `xclip` (`text/uri-list`, `image/png`, plain text).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hespa_proto::Attachment;
use uuid::Uuid;

/// Result of reading the host clipboard on `Ctrl+V` / `/paste` / clicking `Paste`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPayload {
    Attachments(Vec<Attachment>),
    Text(String),
    Empty,
}

/// Returns a writable cache directory for clipboard-captured images.
pub fn clipboard_attachment_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        let dir = PathBuf::from(home)
            .join(".hespa")
            .join("cache")
            .join("attachments");
        if fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    let fallback = std::env::temp_dir().join("hespa-attachments");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

/// Builds a protocol v5 [`Attachment`] from a path on disk, reading its byte size when available.
pub fn attachment_from_disk_path(path: &Path) -> Attachment {
    let size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    Attachment::from_path(path.to_string_lossy().into_owned(), size_bytes)
}

/// Expands a single user-provided path string (handling surrounding quotes, POSIX backslash
/// escapes, `file://` URLs, and leading `~/`).
pub fn expand_single_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let tokens = tokenize_path_list(trimmed);
    if tokens.len() == 1 {
        let expanded = normalize_path_token(&tokens[0]);
        if !expanded.is_empty() {
            return Some(PathBuf::from(expanded));
        }
    }
    let fallback = normalize_path_token(trimmed.trim_matches('"').trim_matches('\'').trim());
    (!fallback.is_empty()).then(|| PathBuf::from(fallback))
}

/// Parses pasted text (e.g. macOS Finder drag-and-drop or copied path list) into existing files.
///
/// Supports:
/// - POSIX backslash-escaped spaces & punctuation (`/Users/alice/Desktop/Screenshot\ 2026.png`)
/// - Single-quoted or double-quoted paths (`'/path/with spaces.pdf'`, `"/path/doc.docx"`)
/// - `file://` and `file://localhost/` URLs with percent-encoding (`file:///tmp/my%20file.pdf`)
/// - Leading `~/` home directory expansion
/// - Multi-file space- or newline-separated drops
///
/// Returns `Some(paths)` ONLY when at least one path is parsed AND every parsed path exists as a
/// regular file on disk (`Path::is_file()`). Otherwise returns `None` so normal text pastes cleanly.
pub fn parse_pasted_file_paths(raw: &str) -> Option<Vec<PathBuf>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Try line-by-line first when multi-line (e.g. `text/uri-list` or Finder multi-copy).
    let lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if lines.len() > 1 {
        let mut line_paths = Vec::with_capacity(lines.len());
        let mut all_valid = true;
        for line in &lines {
            let normalized = normalize_path_token(line.trim_matches('"').trim_matches('\''));
            let p = PathBuf::from(normalized);
            if p.is_file() {
                line_paths.push(p);
            } else {
                all_valid = false;
                break;
            }
        }
        if all_valid && !line_paths.is_empty() {
            return Some(line_paths);
        }
    }

    // 2. Shell-style tokenization (handles Finder drag-and-drop with `\ ` escapes and quotes).
    let tokens = tokenize_path_list(trimmed);
    if tokens.is_empty() {
        return None;
    }
    let mut resolved = Vec::with_capacity(tokens.len());
    for token in tokens {
        let normalized = normalize_path_token(&token);
        if normalized.is_empty() {
            return None;
        }
        let path = PathBuf::from(normalized);
        if !path.is_file() {
            return None;
        }
        resolved.push(path);
    }
    if resolved.is_empty() {
        None
    } else {
        Some(resolved)
    }
}

/// Tokenizes a string of shell-escaped or quoted file paths separated by whitespace.
pub(crate) fn tokenize_path_list(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = input.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut token_started = false;

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                if let Some(&next) = chars.peek()
                    && matches!(next, '"' | '\\' | '$' | '`')
                {
                    cur.push(next);
                    chars.next();
                } else {
                    cur.push(ch);
                }
            } else {
                cur.push(ch);
            }
            continue;
        }

        match ch {
            '\'' => {
                in_single = true;
                token_started = true;
            }
            '"' => {
                in_double = true;
                token_started = true;
            }
            '\\' => {
                token_started = true;
                if let Some(escaped) = chars.next() {
                    cur.push(escaped);
                } else {
                    cur.push('\\');
                }
            }
            c if c.is_whitespace() => {
                if token_started || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    token_started = false;
                }
            }
            c => {
                token_started = true;
                cur.push(c);
            }
        }
    }

    if token_started || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Normalizes `file://` URLs (with percent-decoding) and leading `~/` home paths.
pub(crate) fn normalize_path_token(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("file://localhost/") {
        return format!("/{}", percent_decode(rest));
    }
    if let Some(rest) = trimmed.strip_prefix("file:///") {
        return format!("/{}", percent_decode(rest));
    }
    if let Some(rest) = trimmed.strip_prefix("file://") {
        return percent_decode(rest);
    }
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return format!("{}/{}", home.trim_end_matches('/'), rest);
    }
    trimmed.to_owned()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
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
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Reads the host system clipboard in priority order:
/// 1. Copied Finder/file-manager files -> `ClipboardPayload::Attachments`
/// 2. Copied image data (PNG/TIFF/JPEG) -> saved to cache dir -> `ClipboardPayload::Attachments`
/// 3. Clipboard text that resolves entirely to existing local file paths -> `Attachments`
/// 4. Plain text -> `ClipboardPayload::Text`
pub fn read_system_clipboard() -> ClipboardPayload {
    if cfg!(target_os = "macos") {
        read_macos_clipboard()
    } else {
        read_linux_clipboard()
    }
}

fn read_macos_clipboard() -> ClipboardPayload {
    // 1. Copied Finder files (`«class furl»` or list of aliases).
    if let Some(files) = read_macos_clipboard_files()
        && !files.is_empty()
    {
        let attachments = files.iter().map(|p| attachment_from_disk_path(p)).collect();
        return ClipboardPayload::Attachments(attachments);
    }

    // 2. Copied image data (`PNGf`, `TIFF`, `JPEG`).
    if let Some(img_path) = read_macos_clipboard_image() {
        return ClipboardPayload::Attachments(vec![attachment_from_disk_path(&img_path)]);
    }

    // 3. Plain text via `pbpaste` (auto-attaching when it consists solely of existing file paths).
    if let Some(text) = run_command_stdout("pbpaste", &[]) {
        if text.is_empty() {
            return ClipboardPayload::Empty;
        }
        if let Some(paths) = parse_pasted_file_paths(&text) {
            let attachments = paths.iter().map(|p| attachment_from_disk_path(p)).collect();
            return ClipboardPayload::Attachments(attachments);
        }
        return ClipboardPayload::Text(text);
    }

    ClipboardPayload::Empty
}

fn read_macos_clipboard_files() -> Option<Vec<PathBuf>> {
    // Only invoke file-list extraction when `clipboard info` indicates file URLs (`furl` / `fusd` / `alis`).
    let info = run_command_stdout("osascript", &["-e", "clipboard info"])?;
    let has_files = info.contains("furl") || info.contains("fusd") || info.contains("alis");
    if !has_files {
        return None;
    }

    let script = concat!(
        "try\n",
        "  set singlePath to POSIX path of (the clipboard as «class furl»)\n",
        "  return singlePath\n",
        "on error\n",
        "  try\n",
        "    set itemsList to the clipboard as list\n",
        "    set outPaths to {}\n",
        "    repeat with itm in itemsList\n",
        "      try\n",
        "        set end of outPaths to POSIX path of (itm as alias)\n",
        "      end try\n",
        "    end repeat\n",
        "    set AppleScript's text item delimiters to linefeed\n",
        "    return outPaths as text\n",
        "  on error\n",
        "    return \"\"\n",
        "  end try\n",
        "end try"
    );
    let raw = run_command_stdout("osascript", &["-e", script])?;
    let paths: Vec<PathBuf> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .collect();
    if paths.is_empty() { None } else { Some(paths) }
}

fn read_macos_clipboard_image() -> Option<PathBuf> {
    let info = run_command_stdout("osascript", &["-e", "clipboard info"])?;
    let has_png = info.contains("PNGf");
    let has_tiff = info.contains("TIFF");
    let has_jpeg = info.contains("JPEG");
    if !has_png && !has_tiff && !has_jpeg {
        return None;
    }

    let dir = clipboard_attachment_dir();
    let out_path = dir.join(format!("clip-{}.png", Uuid::new_v4().simple()));
    let out_str = out_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");

    // macOS automatically coerces clipboard images to `«class PNGf»` when requested.
    let script = format!(
        "try\n\
           set imgData to the clipboard as «class PNGf»\n\
           set outFile to open for access POSIX file \"{out_str}\" with write permission\n\
           set eof of outFile to 0\n\
           write imgData to outFile\n\
           close access outFile\n\
           return \"ok\"\n\
         on error\n\
           try\n\
             close access POSIX file \"{out_str}\"\n\
           end try\n\
           return \"\"\n\
         end try"
    );
    let status = run_command_stdout("osascript", &["-e", &script])?;
    if status.trim() == "ok" && fs::metadata(&out_path).is_ok_and(|m| m.len() > 0) {
        return Some(out_path);
    }
    let _ = fs::remove_file(&out_path);
    None
}

fn read_linux_clipboard() -> ClipboardPayload {
    // 1. Wayland (`wl-paste`)
    if let Some(types) = run_command_stdout("wl-paste", &["--list-types"]) {
        if types.lines().any(|t| t.trim() == "text/uri-list")
            && let Some(uris) = run_command_stdout("wl-paste", &["--type", "text/uri-list"])
            && let Some(paths) = parse_pasted_file_paths(&uris)
        {
            return ClipboardPayload::Attachments(
                paths.iter().map(|p| attachment_from_disk_path(p)).collect(),
            );
        }
        if types.lines().any(|t| t.trim() == "image/png")
            && let Some(bytes) = run_command_bytes("wl-paste", &["--type", "image/png"])
            && !bytes.is_empty()
            && let Some(saved) = save_clipboard_png(&bytes)
        {
            return ClipboardPayload::Attachments(vec![attachment_from_disk_path(&saved)]);
        }
        if let Some(text) = run_command_stdout("wl-paste", &["--no-newline"]) {
            return classify_clipboard_text(text);
        }
    }

    // 2. X11 (`xclip`)
    if let Some(targets) =
        run_command_stdout("xclip", &["-selection", "clipboard", "-t", "TARGETS", "-o"])
    {
        if targets.lines().any(|t| t.trim() == "text/uri-list")
            && let Some(uris) = run_command_stdout(
                "xclip",
                &["-selection", "clipboard", "-t", "text/uri-list", "-o"],
            )
            && let Some(paths) = parse_pasted_file_paths(&uris)
        {
            return ClipboardPayload::Attachments(
                paths.iter().map(|p| attachment_from_disk_path(p)).collect(),
            );
        }
        if targets.lines().any(|t| t.trim() == "image/png")
            && let Some(bytes) = run_command_bytes(
                "xclip",
                &["-selection", "clipboard", "-t", "image/png", "-o"],
            )
            && !bytes.is_empty()
            && let Some(saved) = save_clipboard_png(&bytes)
        {
            return ClipboardPayload::Attachments(vec![attachment_from_disk_path(&saved)]);
        }
        if let Some(text) = run_command_stdout("xclip", &["-selection", "clipboard", "-o"]) {
            return classify_clipboard_text(text);
        }
    }

    ClipboardPayload::Empty
}

fn classify_clipboard_text(text: String) -> ClipboardPayload {
    if text.is_empty() {
        return ClipboardPayload::Empty;
    }
    if let Some(paths) = parse_pasted_file_paths(&text) {
        return ClipboardPayload::Attachments(
            paths.iter().map(|p| attachment_from_disk_path(p)).collect(),
        );
    }
    ClipboardPayload::Text(text)
}

fn save_clipboard_png(bytes: &[u8]) -> Option<PathBuf> {
    let path = clipboard_attachment_dir().join(format!("clip-{}.png", Uuid::new_v4().simple()));
    fs::write(&path, bytes).ok()?;
    Some(path)
}

fn run_command_stdout(cmd: &str, args: &[&str]) -> Option<String> {
    let bytes = run_command_bytes(cmd, args)?;
    String::from_utf8(bytes).ok()
}

fn run_command_bytes(cmd: &str, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if output.status.success() {
        Some(output.stdout)
    } else {
        None
    }
}
