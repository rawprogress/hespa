//! Power-user session command types (`/btw`, `/bg`, `/handoff`, `/save`),
//! `@`-context reference completions, and chat deliverable artifacts.

use serde::{Deserialize, Serialize};

/// Output format for exporting a session transcript (`/save`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Markdown,
    Json,
    Html,
}

impl ExportFormat {
    /// Returns the canonical snake_case wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Json => "json",
            Self::Html => "html",
        }
    }

    /// Returns the conventional filename extension (without leading dot).
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Json => "json",
            Self::Html => "html",
        }
    }

    /// Parses a format string (case-insensitive), falling back to [`Self::Markdown`].
    pub fn parse_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "json" => Self::Json,
            "html" | "htm" => Self::Html,
            _ => Self::Markdown,
        }
    }
}

/// External messaging bridge target for `/handoff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum HandoffTarget {
    Telegram,
    Discord,
    Slack,
}

impl HandoffTarget {
    /// Returns the canonical snake_case wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Telegram => "telegram",
            Self::Discord => "discord",
            Self::Slack => "slack",
        }
    }

    /// Parses a handoff target name (case-insensitive).
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "telegram" | "tg" => Some(Self::Telegram),
            "discord" | "dc" => Some(Self::Discord),
            "slack" => Some(Self::Slack),
            _ => None,
        }
    }
}

/// Autocomplete suggestion for `@`-prefixed context references in the composer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ContextRefSuggestion {
    /// The full insertable token (e.g. `@file:src/lib.rs`, `@git:diff`, `@memory:rust`).
    pub token: String,
    /// Human-readable display label shown in the completion popup.
    pub label: String,
    /// Category tag (e.g. `"file"`, `"git"`, `"memory"`, `"knowledge"`, `"kanban"`).
    pub kind: String,
}

/// High-level media category for a chat [`DeliverableFile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum DeliverableKind {
    Image,
    Document,
    Data,
    Archive,
    Audio,
    Video,
}

impl DeliverableKind {
    /// Returns the canonical snake_case wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Document => "document",
            Self::Data => "data",
            Self::Archive => "archive",
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }

    /// Parses a deliverable kind string (case-insensitive).
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "image" => Some(Self::Image),
            "document" => Some(Self::Document),
            "data" => Some(Self::Data),
            "archive" => Some(Self::Archive),
            "audio" => Some(Self::Audio),
            "video" => Some(Self::Video),
            _ => None,
        }
    }
}

/// Metadata describing an artifact emitted into chat via Deliverable Mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct DeliverableFile {
    pub id: String,
    pub path: String,
    pub filename: String,
    pub kind: DeliverableKind,
    pub mime_type: String,
    #[serde(default)]
    pub size_bytes: u64,
}
