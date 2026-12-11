//! Direct channel sends: the `channel_send` MCP tool, the `send_to_channel` frame (TUI
//! `/send`, Web "Send to channel", `hespa channels send`).
//!
//! A send follows the rules of job `deliver_to`: the bridge delivers to an explicit chat
//! only when it is allowlisted, and a target without a chat goes to the bridge's Inbox
//! chats. Unlike job output, the caller waits for the bridge to confirm where the message
//! went, so the result says what was delivered.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use hespa_proto::{ChannelDelivery, ChannelSendReport, DeliverableFile, DeliveryTarget};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{DaemonBroadcast, SessionManager};

/// Answer channel for one send: `(chats, error)` from the bridge.
pub(crate) type ChannelSendWaiter = oneshot::Sender<(Vec<String>, Option<String>)>;

/// How long a send waits for its bridge to confirm.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(10);
/// With files the bridge confirms after the uploads, which can take a while.
const CONFIRM_TIMEOUT_WITH_FILES: Duration = Duration::from_secs(180);

fn failed(target: impl Into<String>, error: impl Into<String>) -> ChannelSendReport {
    ChannelSendReport {
        target: target.into(),
        delivered_to: Vec::new(),
        files: 0,
        error: Some(error.into()),
    }
}

impl SessionManager {
    /// Sends `text` and `files` to a channel target now and waits for the bridge to say
    /// where it went. `bot_id` is named as the sender (`@bot`).
    pub async fn send_to_channel(
        &self,
        target: &str,
        text: &str,
        files: Vec<DeliverableFile>,
        bot_id: Option<Uuid>,
        session_id: Option<Uuid>,
    ) -> ChannelSendReport {
        let report = self
            .send_to_channel_inner(target, text, files, bot_id, session_id)
            .await;
        self.record_audit(bot_id, session_id, "channel_send", &report.summary());
        report
    }

    async fn send_to_channel_inner(
        &self,
        target: &str,
        text: &str,
        files: Vec<DeliverableFile>,
        bot_id: Option<Uuid>,
        session_id: Option<Uuid>,
    ) -> ChannelSendReport {
        let parsed: DeliveryTarget = match target.parse() {
            Ok(t) => t,
            Err(err) => return failed(target.trim(), err),
        };
        let label = parsed.to_string();
        let DeliveryTarget::Channel { channel, chat } = parsed else {
            return failed(
                label,
                "use a channel target such as telegram or telegram:<chat_id> (inbox and ntfy are not channels)",
            );
        };
        if text.trim().is_empty() && files.is_empty() {
            return failed(label, "nothing to send");
        }
        if !self.channels.has_bridge_connection(channel) {
            return failed(
                label,
                format!(
                    "the {} bridge is not running on this daemon",
                    channel.label()
                ),
            );
        }
        let id = Uuid::new_v4();
        let (tx, rx) = oneshot::channel();
        if let Ok(mut waiters) = self.channel_send_waiters.lock() {
            waiters.insert(id, tx);
        }
        let file_count = files.len();
        let _ = self.tx.send(DaemonBroadcast::ChannelDelivery(Box::new(
            ChannelDelivery {
                id,
                channel,
                chat,
                bot_id: bot_id.unwrap_or_else(Uuid::nil),
                session_id,
                title: String::new(),
                text: text.trim().to_owned(),
                created_at: Utc::now(),
                files,
            },
        )));
        let wait = if file_count > 0 {
            CONFIRM_TIMEOUT_WITH_FILES
        } else {
            CONFIRM_TIMEOUT
        };
        let outcome = tokio::time::timeout(wait, rx).await;
        if let Ok(mut waiters) = self.channel_send_waiters.lock() {
            waiters.remove(&id);
        }
        match outcome {
            Ok(Ok((_, Some(error)))) => failed(label, error),
            Ok(Ok((chats, None))) if chats.is_empty() => {
                failed(label, "the bridge found no chat to send to")
            }
            Ok(Ok((chats, None))) => ChannelSendReport {
                target: label,
                delivered_to: chats
                    .iter()
                    .map(|chat| format!("{}:{chat}", channel.as_str()))
                    .collect(),
                files: file_count,
                error: None,
            },
            Ok(Err(_)) | Err(_) => failed(
                label,
                format!(
                    "no confirmation from the {} bridge within {} s",
                    channel.label(),
                    wait.as_secs()
                ),
            ),
        }
    }

    /// A bridge handled the channel delivery `id` (`channel_delivery_result`). Results of
    /// job deliveries nobody waits for are ignored.
    pub fn channel_delivery_result(&self, id: Uuid, chats: Vec<String>, error: Option<String>) {
        let waiter = self
            .channel_send_waiters
            .lock()
            .ok()
            .and_then(|mut waiters| waiters.remove(&id));
        if let Some(tx) = waiter {
            let _ = tx.send((chats, error));
        }
    }

    /// Registers a file for a channel send. With `workspace`, a relative path is resolved
    /// in it and the file must stay inside it (agents); without, the path must be absolute
    /// (the operator's own clients).
    pub fn register_channel_file(
        &self,
        session_id: Option<Uuid>,
        path: &str,
        workspace: Option<&Path>,
    ) -> Result<DeliverableFile, String> {
        let file = resolve_channel_file(path, workspace)?;
        self.store
            .register_deliverable(
                session_id,
                &file.path.to_string_lossy(),
                &file.filename,
                file.kind,
                file.mime_type,
                file.size_bytes,
            )
            .map_err(|err| format!("cannot register `{path}`: {err}"))
    }
}

/// A file checked for sending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChannelFile {
    pub path: PathBuf,
    pub filename: String,
    pub kind: hespa_proto::DeliverableKind,
    pub mime_type: &'static str,
    pub size_bytes: u64,
}

/// Resolves and checks a file to send: it must exist as a regular file, have a deliverable
/// type (documents, images, data, archives, audio, video; no source code), not be a
/// sensitive file (keys, `.env`, credentials) and, with `workspace`, lie inside it after
/// resolving symlinks.
pub(crate) fn resolve_channel_file(
    path: &str,
    workspace: Option<&Path>,
) -> Result<ChannelFile, String> {
    let raw = Path::new(path.trim());
    if raw.as_os_str().is_empty() {
        return Err("empty file path".to_owned());
    }
    let resolved = match workspace {
        Some(ws) if raw.is_relative() => ws.join(raw),
        Some(_) => raw.to_path_buf(),
        None if raw.is_absolute() => raw.to_path_buf(),
        None => return Err(format!("`{path}` is not an absolute path")),
    };
    let canonical =
        std::fs::canonicalize(&resolved).map_err(|err| format!("cannot open `{path}`: {err}"))?;
    if let Some(ws) = workspace {
        let root = std::fs::canonicalize(ws)
            .map_err(|err| format!("cannot resolve the workspace: {err}"))?;
        if !canonical.starts_with(&root) {
            return Err(format!("`{path}` is outside the bot's workspace"));
        }
    }
    if crate::context_refs::is_sensitive_path(raw)
        || crate::context_refs::is_sensitive_path(&canonical)
    {
        return Err(format!("`{path}` looks like a secret and is never sent"));
    }
    let meta =
        std::fs::metadata(&canonical).map_err(|err| format!("cannot open `{path}`: {err}"))?;
    if !meta.is_file() {
        return Err(format!("`{path}` is not a regular file"));
    }
    let (kind, mime_type) =
        crate::deliverables::classify_deliverable_path(&canonical.to_string_lossy()).ok_or_else(
            || format!("`{path}` has a file type that is not sent (documents, images, data, archives, audio and video only)"),
        )?;
    let filename = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_owned();
    Ok(ChannelFile {
        path: canonical,
        filename,
        kind,
        mime_type,
        size_bytes: meta.len(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn files_must_stay_in_the_workspace_and_have_a_deliverable_type() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join("out")).unwrap();
        std::fs::write(ws.join("out/report.pdf"), b"%PDF").unwrap();
        std::fs::write(ws.join("main.rs"), b"fn main() {}").unwrap();
        std::fs::write(ws.join(".env"), b"TOKEN=x").unwrap();
        std::fs::write(tmp.path().join("outside.pdf"), b"%PDF").unwrap();

        let ok = resolve_channel_file("out/report.pdf", Some(&ws)).unwrap();
        assert_eq!(ok.filename, "report.pdf");
        assert_eq!(ok.mime_type, "application/pdf");
        assert_eq!(ok.size_bytes, 4);
        let abs = ws.join("out/report.pdf");
        assert!(resolve_channel_file(&abs.to_string_lossy(), Some(&ws)).is_ok());

        for (path, needle) in [
            ("../outside.pdf", "outside"),
            ("main.rs", "file type"),
            (".env", "secret"),
            ("missing.pdf", "cannot open"),
            ("out", "regular file"),
        ] {
            let err = resolve_channel_file(path, Some(&ws)).unwrap_err();
            assert!(err.contains(needle), "{path}: {err}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path().join("outside.pdf"), ws.join("link.pdf"))
                .unwrap();
            let err = resolve_channel_file("link.pdf", Some(&ws)).unwrap_err();
            assert!(err.contains("outside"), "{err}");
        }
        // Operator clients: absolute paths only, anywhere.
        let outside = tmp.path().join("outside.pdf");
        assert!(resolve_channel_file(&outside.to_string_lossy(), None).is_ok());
        assert!(resolve_channel_file("outside.pdf", None).is_err());
    }
}
