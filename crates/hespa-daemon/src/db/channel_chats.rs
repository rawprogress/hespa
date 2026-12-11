//! The chats each session was paired with per channel (`channel_session_chats`): channel
//! bridges read them when they connect, so a session's replies reach its chat across
//! daemon restarts.

use chrono::{DateTime, Utc};
use hespa_proto::{ChannelKind, ChannelSessionChat};
use rusqlite::params;
use uuid::Uuid;

use super::{DbError, Store};

/// Most chats returned per channel (the most recently used ones).
pub const MAX_CHANNEL_CHATS: u32 = 500;

impl Store {
    /// Records that `chat` of `channel` wrote to `session_id` (or got it by `/handoff`).
    pub fn record_channel_chat(
        &self,
        channel: ChannelKind,
        chat: &str,
        session_id: Uuid,
        bot_id: Uuid,
    ) -> Result<(), DbError> {
        let chat = chat.trim();
        if chat.is_empty() {
            return Ok(());
        }
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO channel_session_chats (channel, chat, session_id, bot_id, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (channel, chat, session_id) DO UPDATE SET updated_at = excluded.updated_at",
            params![
                channel.as_str(),
                chat,
                session_id.to_string(),
                bot_id.to_string(),
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// The most recently used chats of `channel` with their sessions, oldest first.
    pub fn list_channel_chats(
        &self,
        channel: ChannelKind,
        limit: u32,
    ) -> Result<Vec<ChannelSessionChat>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT c.session_id, c.bot_id, c.chat, s.last_seq, c.updated_at \
             FROM channel_session_chats c JOIN sessions s ON s.id = c.session_id \
             WHERE c.channel = ?1 ORDER BY c.updated_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![channel.as_str(), limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (session_id, bot_id, chat, last_seq, updated_at) = row?;
            let (Ok(session_id), Ok(bot_id)) =
                (Uuid::parse_str(&session_id), Uuid::parse_str(&bot_id))
            else {
                continue;
            };
            let updated_at = DateTime::parse_from_rfc3339(&updated_at)
                .map_or_else(|_| Utc::now(), |t| t.with_timezone(&Utc));
            out.push(ChannelSessionChat {
                session_id,
                bot_id,
                chat,
                last_seq,
                updated_at,
            });
        }
        out.reverse();
        Ok(out)
    }
}
