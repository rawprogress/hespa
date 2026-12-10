//! Configuration problems reported by the daemon (`config.toml`, `.hespa.toml`, stored
//! bot / job / hook settings) and the demo data for them.

use hespa_proto::{ConfigIssue, ConfigIssueKind};

/// `1 config problem` / `3 config problems`.
pub fn count_label(n: usize) -> String {
    format!("{n} config problem{}", if n == 1 { "" } else { "s" })
}

/// Demo mode: one unknown key with a suggestion, as `hespa config validate` would report it.
pub fn demo_config_issues() -> Vec<ConfigIssue> {
    vec![ConfigIssue {
        kind: ConfigIssueKind::UnknownKey,
        file: "~/.config/hespa/config.toml".to_owned(),
        line: Some(14),
        column: Some(1),
        key: "autopilot.max_restart_resume".to_owned(),
        message: "unknown key `autopilot.max_restart_resume` is ignored".to_owned(),
        suggestion: Some("autopilot.max_restart_resumes".to_owned()),
    }]
}
