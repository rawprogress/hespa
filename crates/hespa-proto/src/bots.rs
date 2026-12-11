use super::*;

/// Untouched native CLI engine backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    #[default]
    ClaudeCode,
    Codex,
    Gemini,
    Antigravity,
    /// Any Agent Client Protocol agent, launched from the bot's [`AcpAgentConfig`].
    Acp,
}

impl EngineKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Antigravity => "antigravity",
            Self::Acp => "acp",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::Gemini => "Gemini CLI",
            Self::Antigravity => "Antigravity CLI",
            Self::Acp => "ACP agent",
        }
    }

    /// Whether a message sent in steer mode reaches the running turn (Claude Code's
    /// stream-json input, Codex `turn/steer`) instead of being queued for the next turn.
    /// Codex sessions on the `exec` fallback transport still queue.
    pub const fn supports_mid_turn_steer(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex)
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "codex" | "codex_cli" => Self::Codex,
            "gemini" | "gemini_cli" => Self::Gemini,
            "antigravity" | "antigravity_cli" | "agy" => Self::Antigravity,
            "acp" | "acp_agent" => Self::Acp,
            _ => Self::ClaudeCode,
        }
    }
}

/// Explicit authentication mode per bot. Hespa never silently falls back
/// across providers or reads credentials from keychains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    Subscription,
    ApiKey {
        env_var: String,
    },
    CustomEndpoint {
        base_url: String,
        api_key_env: String,
    },
}

/// Permission policy passed directly to the engine CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    #[default]
    BypassPermissions,
    Manual,
    AcceptEdits,
    Plan,
    DontAsk,
    /// Claude Code's classifier-based `auto` mode. Engines without an equivalent treat it
    /// like `Manual` (every risky action still asks).
    Auto,
}

impl PermissionMode {
    pub const fn as_cli_arg(self) -> &'static str {
        match self {
            Self::BypassPermissions => "bypassPermissions",
            Self::Manual => "manual",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::DontAsk => "dontAsk",
            Self::Auto => "auto",
        }
    }
}

/// Reasoning effort level passed directly to the engine CLI (`--effort` on Claude Code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    #[default]
    Default,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningEffort {
    pub const ALL: &'static [Self] = &[
        Self::Default,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    pub const fn as_cli_arg(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
            Self::XHigh => Some("xhigh"),
            Self::Max => Some("max"),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Self::Low,
            "medium" | "med" => Self::Medium,
            "high" => Self::High,
            "xhigh" | "extra" => Self::XHigh,
            "max" => Self::Max,
            _ => Self::Default,
        }
    }
}

/// Multimodal attachment submitted alongside a user message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Attachment {
    Image {
        path: String,
        media_type: String,
    },
    File {
        path: String,
        filename: String,
        media_type: String,
        #[serde(default)]
        size_bytes: u64,
    },
}

/// Largest image the daemon serves inline and clients decode for previews (50 MiB, the
/// upload limit).
pub const MAX_INLINE_IMAGE_BYTES: u64 = 50 * 1024 * 1024;

/// MIME type of a PNG, JPEG, GIF or WebP file judged by its leading bytes (the raster
/// formats chats preview inline), or `None` for anything else.
pub fn sniff_raster_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

pub(super) fn path_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

impl Attachment {
    /// Returns the filesystem path of the attachment.
    pub fn path(&self) -> &str {
        match self {
            Self::Image { path, .. } | Self::File { path, .. } => path,
        }
    }

    /// Returns the MIME media type of the attachment.
    pub fn media_type(&self) -> &str {
        match self {
            Self::Image { media_type, .. } | Self::File { media_type, .. } => media_type,
        }
    }

    /// Returns the display filename (basename of `path` for `Image`, explicit `filename` for `File`).
    pub fn filename(&self) -> &str {
        match self {
            Self::Image { path, .. } => path_basename(path),
            Self::File { filename, .. } => filename,
        }
    }

    /// Returns `true` when this attachment is an inline raster [`Attachment::Image`].
    pub const fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. })
    }

    /// Guesses a MIME media type from a file path's extension, falling back to
    /// `"application/octet-stream"`.
    pub fn guess_media_type(path: &str) -> &'static str {
        let name = path_basename(path);
        let ext = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_ascii_lowercase(),
            _ => return "application/octet-stream",
        };
        match ext.as_str() {
            // Raster & vector images
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            "tif" | "tiff" => "image/tiff",
            "avif" => "image/avif",
            "heic" | "heif" => "image/heic",
            // Documents
            "pdf" => "application/pdf",
            "doc" => "application/msword",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xls" => "application/vnd.ms-excel",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "ppt" => "application/vnd.ms-powerpoint",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "rtf" => "application/rtf",
            "odt" => "application/vnd.oasis.opendocument.text",
            // Plain text & structured data
            "txt" | "log" => "text/plain",
            "md" | "markdown" => "text/markdown",
            "csv" => "text/csv",
            "tsv" => "text/tab-separated-values",
            "json" | "jsonl" => "application/json",
            "yaml" | "yml" => "application/yaml",
            "toml" => "application/toml",
            "xml" => "application/xml",
            "html" | "htm" => "text/html",
            "css" => "text/css",
            // Audio
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" | "oga" => "audio/ogg",
            "m4a" => "audio/mp4",
            "flac" => "audio/flac",
            "aac" => "audio/aac",
            "opus" => "audio/opus",
            // Video
            "mp4" | "m4v" => "video/mp4",
            "webm" => "video/webm",
            "mov" => "video/quicktime",
            "mkv" => "video/x-matroska",
            "avi" => "video/x-msvideo",
            // Archives
            "zip" => "application/zip",
            "gz" | "tgz" => "application/gzip",
            "tar" => "application/x-tar",
            "bz2" => "application/x-bzip2",
            "xz" => "application/x-xz",
            "7z" => "application/x-7z-compressed",
            "rar" => "application/vnd.rar",
            // Source code
            "rs" => "text/x-rust",
            "py" => "text/x-python",
            "js" | "mjs" | "cjs" => "text/javascript",
            "ts" | "mts" | "cts" => "text/typescript",
            "jsx" | "tsx" => "text/plain",
            "sh" | "bash" | "zsh" => "text/x-shellscript",
            "sql" => "application/sql",
            "c" | "h" => "text/x-c",
            "cc" | "cpp" | "cxx" | "hpp" => "text/x-c++",
            "go" => "text/x-go",
            "java" => "text/x-java",
            _ => "application/octet-stream",
        }
    }

    /// Builds an [`Attachment`] from a local file path and byte size.
    ///
    /// Raster images (`png`, `jpeg`, `webp`, `gif`) produce [`Attachment::Image`];
    /// all other media and document types (including PDFs, SVGs, Office docs,
    /// audio, video, archives, and text) produce [`Attachment::File`].
    pub fn from_path(path: impl Into<String>, size_bytes: u64) -> Self {
        let path = path.into();
        let media_type = Self::guess_media_type(&path);
        if matches!(
            media_type,
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            Self::Image {
                path,
                media_type: media_type.to_owned(),
            }
        } else {
            let filename = path_basename(&path).to_owned();
            Self::File {
                path,
                filename,
                media_type: media_type.to_owned(),
                size_bytes,
            }
        }
    }
}

/// A configured bot managed by Hespa.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct Bot {
    pub id: Uuid,
    pub name: String,
    pub engine: EngineKind,
    pub model: Option<String>,
    #[serde(default)]
    pub effort: ReasoningEffort,
    pub auth_mode: AuthMode,
    pub workspace_path: String,
    pub persona: String,
    pub permissions: PermissionMode,
    pub created_at: DateTime<Utc>,
    /// ACP agent launch settings (only used by `EngineKind::Acp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpAgentConfig>,
    /// Antigravity CLI only: run `agy acp` with a Hespa-owned profile directory
    /// (`--gemini-dir <data_dir>/engines/antigravity/<bot_id>`) instead of the user's
    /// shared `~/.gemini` profile (global skills, commands, MCP cache). `None` follows
    /// `[engine.antigravity] isolated_profile` (off by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_profile: Option<bool>,
}

impl Bot {
    /// Whether this bot runs with an isolated engine profile, given the global default.
    pub fn uses_isolated_profile(&self, global_default: bool) -> bool {
        self.engine == EngineKind::Antigravity && self.isolated_profile.unwrap_or(global_default)
    }
}

/// Specification to create a new bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct CreateBotSpec {
    pub name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<EngineKind>", optional))]
    pub engine: EngineKind,
    pub workspace_path: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<String>", optional))]
    pub persona: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<ReasoningEffort>", optional))]
    pub effort: ReasoningEffort,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<AuthMode>", optional))]
    pub auth_mode: AuthMode,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<PermissionMode>", optional))]
    pub permissions: PermissionMode,
    /// ACP agent launch settings (required for `EngineKind::Acp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpAgentConfig>,
}

/// Fields editable on an existing bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "proto.gen.ts", optional_fields = nullable))]
pub struct UpdateBotSpec {
    #[serde(default)]
    pub engine: Option<EngineKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub model: Option<Option<String>>,
    #[serde(default)]
    pub effort: Option<ReasoningEffort>,
    pub permissions: Option<PermissionMode>,
    pub auth_mode: Option<AuthMode>,
    /// Replaces the ACP agent launch settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpAgentConfig>,
    /// Sets [`Bot::isolated_profile`]: `Some(None)` follows the global default again.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub isolated_profile: Option<Option<bool>>,
    /// Writes the persona into persona files whose persona text was edited by hand (the
    /// "reset" for a [`PersonaFileStatus::HandEdited`] file). Only the persona text is
    /// replaced: evolved context, the User Core block and anything after them stay intact.
    /// Without `persona`, the bot's current persona is written.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub force_persona: bool,
}

/// What happened to one engine persona file (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) of a
/// bot workspace after a persona edit or engine switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum PersonaFileStatus {
    /// The file was missing and has been created with the persona.
    Created,
    /// The persona text in the file was replaced.
    Updated,
    /// The file already carried the persona.
    Unchanged,
    /// The persona text in the file differs from the bot's previous persona (edited by
    /// hand), so it was left alone. `UpdateBotSpec::force_persona` overwrites it.
    HandEdited,
    /// The file has no Hespa-managed structure (written by hand, or a project's own
    /// instructions file), so Hespa never writes the persona into it.
    Unmanaged,
    /// Reading or writing the file failed (see [`PersonaFileSync::detail`]).
    Failed,
}

/// One persona file in a [`PersonaSyncReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PersonaFileSync {
    /// File name, e.g. `CLAUDE.md`.
    pub file: String,
    /// Absolute path of the file.
    pub path: String,
    pub status: PersonaFileStatus,
    /// Error message for [`PersonaFileStatus::Failed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// How a persona edit (or engine switch) reached the bot's engine persona files. The engine
/// reads its persona file when a conversation starts: running conversations keep the
/// previous persona until `/clear` or a new thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PersonaSyncReport {
    #[serde(default)]
    pub files: Vec<PersonaFileSync>,
}

impl PersonaSyncReport {
    /// Whether at least one persona file was created or rewritten.
    pub fn changed(&self) -> bool {
        self.files.iter().any(|f| {
            matches!(
                f.status,
                PersonaFileStatus::Created | PersonaFileStatus::Updated
            )
        })
    }

    /// Files the persona could not be written to (hand-edited, unmanaged or failed).
    pub fn skipped(&self) -> impl Iterator<Item = &PersonaFileSync> {
        self.files.iter().filter(|f| {
            matches!(
                f.status,
                PersonaFileStatus::HandEdited
                    | PersonaFileStatus::Unmanaged
                    | PersonaFileStatus::Failed
            )
        })
    }

    /// One user-facing line per skipped file, e.g. for a CLI warning or TUI banner.
    pub fn skipped_messages(&self) -> Vec<String> {
        self.skipped()
            .map(|f| match f.status {
                PersonaFileStatus::HandEdited => format!(
                    "{} was edited by hand, so the new persona was not written there. Edit {} directly, or overwrite its persona text (evolved context and the User Core block are kept).",
                    f.file, f.path
                ),
                PersonaFileStatus::Failed => format!(
                    "Could not write the new persona to {}: {}",
                    f.path,
                    f.detail.as_deref().unwrap_or("unknown error")
                ),
                _ => format!(
                    "{} is not managed by Hespa (no Hespa markers), so the new persona was not written there. Edit {} directly.",
                    f.file, f.path
                ),
            })
            .collect()
    }

    /// Whether any skipped file can be fixed with `UpdateBotSpec::force_persona`.
    pub fn has_hand_edited(&self) -> bool {
        self.files
            .iter()
            .any(|f| f.status == PersonaFileStatus::HandEdited)
    }
}

/// Shown after a persona file changed: engines read it when a conversation starts.
pub const PERSONA_NEXT_CONVERSATION_NOTE: &str =
    "The new persona applies from the next conversation (/clear or a new thread).";
