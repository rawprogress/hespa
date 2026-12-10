//! Portable domain types and configuration for Hespa native multi-media Playbooks.
//!
//! 100% open-source and domain-agnostic: stores Markdown + YAML frontmatter under
//! `<data_dir>/playbooks/<slug>/` (optionally overridable via `config.toml` or
//! `HESPA_PLAYBOOKS_DIR`) and supports both zero-config Hespa bots and any generic
//! OpenAI-compatible HTTP endpoint.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default maximum frames extracted per video/document chapter when Vision is enabled.
pub const DEFAULT_PLAYBOOK_MAX_FRAMES: u32 = 8;

/// Default maximum pixel width for extracted visual frames.
pub const DEFAULT_PLAYBOOK_FRAME_WIDTH: u32 = 1280;

/// Optional generic OpenAI-compatible HTTP endpoint for Playbook observation, synthesis, and consult.
/// Compatible with Ollama, oMLX, LM Studio, vLLM, llama.cpp, OpenRouter, or cloud APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookLlmConfig {
    /// Base URL ending in `/v1` (e.g. `"http://127.0.0.1:11434/v1"`).
    pub base_url: String,
    /// Model identifier exposed by the endpoint.
    pub model: String,
    /// Optional environment variable holding a Bearer API key (never store raw secrets in TOML).
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Whether the endpoint accepts multimodal `image_url` blocks (for video keyframes, PDF renders, images).
    #[serde(default)]
    pub supports_vision: bool,
    /// Maximum frames per chapter sent in a single multimodal turn.
    #[serde(default = "default_playbook_max_frames")]
    pub max_frames_per_chapter: u32,
    /// Maximum pixel width for resized visual frames.
    #[serde(default = "default_playbook_frame_width")]
    pub max_frame_width: u32,
}

/// Optional `[playbooks]` configuration block in `~/.config/hespa/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookConfig {
    /// Optional custom Playbooks root directory (defaults to `<data_dir>/playbooks`).
    #[serde(default)]
    pub dir: Option<String>,
    /// Default output language (`"en"` or `"de"`).
    #[serde(default = "default_playbook_lang")]
    pub default_lang: String,
    /// Optional default Hespa bot name when `[playbooks.llm]` is not configured.
    #[serde(default)]
    pub default_bot: Option<String>,
    /// Optional generic OpenAI-compatible LLM endpoint.
    #[serde(default)]
    pub llm: Option<PlaybookLlmConfig>,
}

impl Default for PlaybookConfig {
    fn default() -> Self {
        Self {
            dir: None,
            default_lang: default_playbook_lang(),
            default_bot: None,
            llm: None,
        }
    }
}

fn default_playbook_lang() -> String {
    "en".to_owned()
}

const fn default_playbook_max_frames() -> u32 {
    DEFAULT_PLAYBOOK_MAX_FRAMES
}

const fn default_playbook_frame_width() -> u32 {
    DEFAULT_PLAYBOOK_FRAME_WIDTH
}

/// High-level media/content category of an ingested Playbook source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum PlaybookSourceKind {
    Video,
    Audio,
    Document,
    #[default]
    WebArticle,
    Image,
    Codebase,
    TextFile,
    Session,
}

impl PlaybookSourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::WebArticle => "web_article",
            Self::Image => "image",
            Self::Codebase => "codebase",
            Self::TextFile => "text_file",
            Self::Session => "session",
        }
    }

    pub fn from_source_type(source_type: &str) -> Self {
        let lower = source_type.trim().to_ascii_lowercase();
        match lower.as_str() {
            "video" | "youtube" | "local-video" | "vimeo" | "mp4" | "mkv" | "mov" | "webm" => {
                Self::Video
            }
            "audio" | "podcast" | "mp3" | "wav" | "m4a" | "ogg" | "flac" | "opus" => Self::Audio,
            "document" | "pdf" | "docx" | "epub" => Self::Document,
            "web" | "web_article" | "github" | "rss" | "html" | "url" => Self::WebArticle,
            "image" | "png" | "jpg" | "jpeg" | "webp" | "diagram" => Self::Image,
            "codebase" | "repo" | "git" | "folder" | "dir" => Self::Codebase,
            "session" | "contribution" | "hespa-session" => Self::Session,
            _ => Self::TextFile,
        }
    }
}

/// Auto-detected runtime media and LLM capabilities for Playbooks (zero hard dependencies).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookCapabilities {
    pub playbooks_dir: String,
    pub yt_dlp: bool,
    pub ffmpeg: bool,
    /// A `[voice]` transcription backend is ready (whisper.cpp, endpoint or command); the
    /// field name is kept for protocol compatibility.
    pub whisper_cli: bool,
    pub pdftotext: bool,
    pub pdftoppm: bool,
    pub unzip: bool,
    pub llm_configured: bool,
    #[serde(default)]
    pub llm_model: Option<String>,
    #[serde(default)]
    pub llm_vision: bool,
}

/// Summary card for a single Playbook directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookSummary {
    pub slug: String,
    pub observation_count: usize,
    pub guide_count: usize,
    pub queue_pending: usize,
    #[serde(default)]
    pub top_tags: Vec<(String, usize)>,
    pub updated_at: DateTime<Utc>,
}

/// Metadata summary of a single Playbook observation file (`observations/*.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookObservationSummary {
    pub slug: String,
    pub rel_path: String,
    pub title: String,
    pub creator: String,
    pub source_url: String,
    pub source_type: String,
    pub source_kind: PlaybookSourceKind,
    pub transcript_source: String,
    pub skill_level: String,
    pub duration: String,
    pub ingested_at: String,
    #[serde(default)]
    pub versions: Vec<String>,
    #[serde(default)]
    pub stack: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub chapters_observed: usize,
}

/// Metadata summary of an emergent Playbook topic guide (`guides/*.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookGuideSummary {
    pub slug: String,
    pub rel_path: String,
    pub title: String,
    pub updated_at: DateTime<Utc>,
}

/// Chapter-level or document-level FTS5 BM25 search hit inside a Playbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookSearchHit {
    pub kind: String,
    pub slug: String,
    pub rel_path: String,
    pub title: String,
    pub obs_title: String,
    pub chapter_index: String,
    pub chapter_title: String,
    pub time_range: String,
    pub tags: String,
    pub versions: String,
    pub stack: String,
    pub skill_level: String,
    pub snippet: String,
    #[serde(default)]
    pub body: Option<String>,
    pub score: f64,
}

/// Real-time progress update broadcast while ingesting, queueing, or synthesizing a Playbook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct PlaybookIngestProgress {
    pub job_id: Uuid,
    pub playbook: String,
    pub target: String,
    pub source_kind: PlaybookSourceKind,
    /// Lifecycle stage: `"fetching" | "extracting" | "observing" | "synthesizing" | "done" | "error"`.
    pub stage: String,
    pub chapter_current: u32,
    pub chapter_total: u32,
    pub message: String,
    #[serde(default)]
    pub output_path: Option<String>,
}
