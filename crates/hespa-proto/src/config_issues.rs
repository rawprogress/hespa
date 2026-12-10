//! Problems found while reading Hespa's configuration files (`config.toml`,
//! `.hespa.toml`, stored bot settings). The daemon logs them at start, sends them to
//! clients in `HelloAck`, and `hespa config validate` turns them into a hard error.

use serde::{Deserialize, Serialize};

/// What kind of configuration problem was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
#[serde(rename_all = "snake_case")]
pub enum ConfigIssueKind {
    /// A key Hespa does not know (typo or removed option); it is ignored.
    #[default]
    UnknownKey,
    /// The file is not valid TOML or a value has the wrong type.
    Invalid,
    /// `config_version` is newer than this build understands.
    NewerVersion,
    /// A stored setting could not be read and a default was used instead.
    Unreadable,
}

impl ConfigIssueKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownKey => "unknown_key",
            Self::Invalid => "invalid",
            Self::NewerVersion => "newer_version",
            Self::Unreadable => "unreadable",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::UnknownKey => "Unknown key",
            Self::Invalid => "Invalid",
            Self::NewerVersion => "Newer version",
            Self::Unreadable => "Unreadable",
        }
    }
}

/// One configuration problem, located as precisely as possible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "proto.gen.ts")
)]
pub struct ConfigIssue {
    #[serde(default)]
    pub kind: ConfigIssueKind,
    /// File path (or a source label such as `bot:coder` for stored settings).
    pub file: String,
    /// 1-based line, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// 1-based column, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// Dotted key path (`telegram.allowed_user_ids`, `gates[0].stage`); empty for whole-file problems.
    #[serde(default)]
    pub key: String,
    pub message: String,
    /// Closest known key, for unknown keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

impl ConfigIssue {
    /// `path:line:col` (as much as is known).
    pub fn location(&self) -> String {
        match (self.line, self.column) {
            (Some(line), Some(col)) => format!("{}:{line}:{col}", self.file),
            (Some(line), None) => format!("{}:{line}", self.file),
            _ => self.file.clone(),
        }
    }

    /// One line for logs and terminals: `config.toml:12:1: unknown key `telegram.bot_tokn` (did you mean `bot_token_env`?)`.
    pub fn display_line(&self) -> String {
        let mut out = format!("{}: {}", self.location(), self.message);
        if let Some(s) = &self.suggestion {
            out.push_str(&format!(" (did you mean `{s}`?)"));
        }
        out
    }
}
