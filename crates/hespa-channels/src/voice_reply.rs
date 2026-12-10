//! Spoken replies (`/voice on|off|status`) shared by the Telegram, Discord and Slack
//! bridges. The per-chat choice is stored in `<data_dir>/chat-voice.json` (owned by the
//! bridges, like the outbound queues); the speech itself comes from the shared
//! `hespa_voice::Speaker`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use uuid::Uuid;

const PREFS_FILE: &str = "chat-voice.json";

static PREFS: Mutex<Option<(PathBuf, BTreeMap<String, bool>)>> = Mutex::new(None);

fn prefs_path(data_dir: &Path) -> PathBuf {
    data_dir.join(PREFS_FILE)
}

fn load(path: &Path) -> BTreeMap<String, bool> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Runs `f` on the cached preferences of `data_dir` (loaded on first use).
fn with_prefs<T>(data_dir: &Path, f: impl FnOnce(&mut BTreeMap<String, bool>) -> T) -> Option<T> {
    let path = prefs_path(data_dir);
    let mut guard = PREFS.lock().ok()?;
    if guard.as_ref().is_none_or(|(p, _)| *p != path) {
        *guard = Some((path.clone(), load(&path)));
    }
    guard.as_mut().map(|(_, prefs)| f(prefs))
}

/// Chat key such as `telegram:42` or `slack:C123`.
pub(crate) fn chat_key(channel: &str, chat: &str) -> String {
    format!("{channel}:{chat}")
}

/// Whether spoken replies are on for `key` (`[voice.speak] default_on` when never set).
pub(crate) fn voice_enabled(data_dir: &Path, key: &str) -> bool {
    let default_on = hespa_voice::shared_speaker().default_on();
    with_prefs(data_dir, |p| p.get(key).copied())
        .flatten()
        .unwrap_or(default_on)
}

/// Stores the choice for `key` and writes the file atomically.
pub(crate) fn set_voice_enabled(data_dir: &Path, key: &str, on: bool) -> std::io::Result<()> {
    let snapshot = with_prefs(data_dir, |p| {
        p.insert(key.to_owned(), on);
        p.clone()
    })
    .unwrap_or_default();
    std::fs::create_dir_all(data_dir)?;
    let path = prefs_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    let raw = serde_json::to_string_pretty(&snapshot).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, raw)?;
    std::fs::rename(&tmp, &path)
}

/// Handles `/voice [on|off|status]` and returns the chat reply.
pub(crate) fn handle_voice_command(data_dir: &Path, key: &str, arg: &str) -> String {
    let speaker = hespa_voice::shared_speaker();
    let status = speaker.status();
    match arg.trim().to_ascii_lowercase().as_str() {
        "on" | "enable" | "yes" => {
            if !status.available() {
                return speaker.unavailable_message();
            }
            match set_voice_enabled(data_dir, key, true) {
                Ok(()) => format!(
                    "Spoken replies are on for this chat ({}). Long replies: {}. `/voice off` turns them off.",
                    status.summary(),
                    long_reply_label(&status)
                ),
                Err(err) => format!("Could not save the voice setting: {err}"),
            }
        }
        "off" | "disable" | "no" => match set_voice_enabled(data_dir, key, false) {
            Ok(()) => "Spoken replies are off for this chat.".to_owned(),
            Err(err) => format!("Could not save the voice setting: {err}"),
        },
        "" | "status" => {
            let on = voice_enabled(data_dir, key);
            format!(
                "Spoken replies: {} for this chat. Text-to-speech: {}. Long replies (over {} characters): {}. Use `/voice on` or `/voice off`.",
                if on { "on" } else { "off" },
                status.summary(),
                status.max_chars,
                long_reply_label(&status)
            )
        }
        other => {
            format!("Unknown option `{other}`. Use `/voice on`, `/voice off` or `/voice status`.")
        }
    }
}

fn long_reply_label(status: &hespa_voice::SpeakStatus) -> &'static str {
    match status.long_reply {
        hespa_proto::LongReplyMode::Excerpt => "text plus the spoken beginning",
        hespa_proto::LongReplyMode::Summary => "text plus a spoken summary",
        hespa_proto::LongReplyMode::TextOnly => "text only",
    }
}

/// Collects the assistant text of a turn so it can be spoken once the turn completes.
#[derive(Debug, Default)]
pub(crate) struct VoiceTurnBuffer {
    turns: HashMap<Uuid, String>,
}

impl VoiceTurnBuffer {
    pub(crate) fn push(&mut self, session_id: Uuid, text: &str) {
        let entry = self.turns.entry(session_id).or_default();
        if !entry.is_empty() {
            entry.push_str("\n\n");
        }
        entry.push_str(text.trim());
    }

    pub(crate) fn take(&mut self, session_id: Uuid) -> Option<String> {
        self.turns
            .remove(&session_id)
            .filter(|t| !t.trim().is_empty())
    }

    pub(crate) fn clear(&mut self, session_id: Uuid) {
        self.turns.remove(&session_id);
    }
}

/// Synthesizes the spoken version of a finished reply (`None` when nothing is spoken).
pub(crate) async fn speak_reply(markdown: &str) -> Option<hespa_voice::SpokenAudio> {
    let speaker = hespa_voice::shared_speaker();
    let text = speaker.speech_for_reply(markdown).await?;
    match speaker.synthesize(&text).await {
        Ok(audio) => Some(audio),
        Err(err) => {
            tracing::warn!(error = %err, "spoken reply failed");
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn voice_prefs_persist_per_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let key = chat_key("telegram", "42");
        assert!(!voice_enabled(tmp.path(), &key));
        set_voice_enabled(tmp.path(), &key, true).unwrap();
        assert!(voice_enabled(tmp.path(), &key));
        assert!(!voice_enabled(tmp.path(), &chat_key("slack", "C1")));
        let raw = std::fs::read_to_string(tmp.path().join(PREFS_FILE)).unwrap();
        assert!(raw.contains("\"telegram:42\": true"), "{raw}");

        let reply = handle_voice_command(tmp.path(), &key, "off");
        assert!(reply.contains("off"));
        assert!(!voice_enabled(tmp.path(), &key));
        assert!(handle_voice_command(tmp.path(), &key, "").starts_with("Spoken replies: off"));
        assert!(handle_voice_command(tmp.path(), &key, "loud").contains("Unknown option"));
    }

    #[test]
    fn turn_buffer_joins_blocks() {
        let mut buf = VoiceTurnBuffer::default();
        let sid = Uuid::new_v4();
        buf.push(sid, "First.");
        buf.push(sid, " Second. ");
        assert_eq!(buf.take(sid).as_deref(), Some("First.\n\nSecond."));
        assert!(buf.take(sid).is_none());
        buf.push(sid, "x");
        buf.clear(sid);
        assert!(buf.take(sid).is_none());
    }
}
