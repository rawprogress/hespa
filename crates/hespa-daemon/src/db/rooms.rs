//! War-Rooms and shared room message persistence.

use chrono::Utc;
use hespa_proto::{Room, RoomMessage};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{DbError, Store, parse_rfc3339_or_now};

impl Store {
    pub fn list_rooms(&self) -> Result<Vec<Room>, DbError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, name, bot_ids_json, created_at, updated_at
             FROM rooms ORDER BY updated_at DESC, name ASC",
        )?;
        let rows = stmt.query_map([], row_to_room)?;
        let mut rooms = Vec::new();
        for row in rows {
            rooms.push(row?);
        }
        Ok(rooms)
    }

    pub fn get_room(&self, room_id: Uuid) -> Result<Room, DbError> {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT id, name, bot_ids_json, created_at, updated_at
             FROM rooms WHERE id = ?1",
            params![room_id.to_string()],
            row_to_room,
        )
        .optional()?
        .ok_or(DbError::RoomNotFound(room_id))
    }

    pub fn create_room(&self, name: &str, bot_ids: &[Uuid]) -> Result<Room, DbError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::InvalidInput("room name is required".to_owned()));
        }
        let mut unique_ids = Vec::with_capacity(bot_ids.len());
        for &bid in bot_ids {
            if !unique_ids.contains(&bid) {
                unique_ids.push(bid);
            }
        }
        let now = Utc::now();
        let room = Room {
            id: Uuid::new_v4(),
            name: trimmed.to_owned(),
            bot_ids: unique_ids,
            created_at: now,
            updated_at: now,
        };
        let bot_ids_json = serde_json::to_string(&room.bot_ids)?;
        let ts = now.to_rfc3339();

        let conn = self.lock_conn();
        let inserted = conn.execute(
            "INSERT INTO rooms (id, name, bot_ids_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![room.id.to_string(), room.name, bot_ids_json, ts, ts],
        );
        if let Err(rusqlite::Error::SqliteFailure(err, _)) = inserted
            && err.code == rusqlite::ErrorCode::ConstraintViolation
        {
            return Err(DbError::DuplicateRoomName(room.name));
        }
        inserted?;
        Ok(room)
    }

    pub fn delete_room(&self, room_id: Uuid) -> Result<(), DbError> {
        let conn = self.lock_conn();
        let affected = conn.execute(
            "DELETE FROM rooms WHERE id = ?1",
            params![room_id.to_string()],
        )?;
        if affected == 0 {
            return Err(DbError::RoomNotFound(room_id));
        }
        Ok(())
    }

    pub fn list_room_messages(&self, room_id: Uuid) -> Result<Vec<RoomMessage>, DbError> {
        let _ = self.get_room(room_id)?;
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, room_id, sender, sender_bot_id, text, ts
             FROM room_messages
             WHERE room_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![room_id.to_string()], row_to_room_message)?;
        let mut msgs = Vec::new();
        for row in rows {
            msgs.push(row?);
        }
        Ok(msgs)
    }

    pub fn recent_room_messages(
        &self,
        room_id: Uuid,
        limit: usize,
    ) -> Result<Vec<RoomMessage>, DbError> {
        let _ = self.get_room(room_id)?;
        let lim = i64::try_from(limit.clamp(1, 200)).unwrap_or(10);
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, room_id, sender, sender_bot_id, text, ts
             FROM (
                 SELECT id, room_id, sender, sender_bot_id, text, ts
                 FROM room_messages
                 WHERE room_id = ?1
                 ORDER BY id DESC
                 LIMIT ?2
             )
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![room_id.to_string(), lim], row_to_room_message)?;
        let mut msgs = Vec::new();
        for row in rows {
            msgs.push(row?);
        }
        Ok(msgs)
    }

    pub fn add_room_message(
        &self,
        room_id: Uuid,
        sender: &str,
        sender_bot_id: Option<Uuid>,
        text: &str,
    ) -> Result<RoomMessage, DbError> {
        let _ = self.get_room(room_id)?;
        let now = Utc::now();
        let ts = now.to_rfc3339();
        let sender_clean = sender.trim().to_owned();
        let room_id_str = room_id.to_string();

        let conn = self.lock_conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO room_messages (room_id, sender, sender_bot_id, text, ts)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                room_id_str,
                sender_clean,
                sender_bot_id.map(|u| u.to_string()),
                text,
                ts,
            ],
        )?;
        let id = tx.last_insert_rowid();
        let _ = tx.execute(
            "UPDATE rooms SET updated_at = ?1 WHERE id = ?2",
            params![ts, room_id_str],
        );
        tx.commit()?;

        Ok(RoomMessage {
            id,
            room_id,
            sender: sender_clean,
            sender_bot_id,
            text: text.to_owned(),
            ts: now,
        })
    }
}

fn row_to_room(row: &rusqlite::Row<'_>) -> rusqlite::Result<Room> {
    let id_str: String = row.get(0)?;
    let name: String = row.get(1)?;
    let bot_ids_json: String = row.get(2)?;
    let created_str: String = row.get(3)?;
    let updated_str: String = row.get(4)?;

    let bot_ids: Vec<Uuid> = serde_json::from_str(&bot_ids_json).unwrap_or_default();
    Ok(Room {
        id: Uuid::parse_str(&id_str).unwrap_or_else(|_| Uuid::nil()),
        name,
        bot_ids,
        created_at: parse_rfc3339_or_now(&created_str),
        updated_at: parse_rfc3339_or_now(&updated_str),
    })
}

fn row_to_room_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoomMessage> {
    let id: i64 = row.get(0)?;
    let room_id_str: String = row.get(1)?;
    let sender: String = row.get(2)?;
    let sender_bot_str: Option<String> = row.get(3)?;
    let text: String = row.get(4)?;
    let ts_str: String = row.get(5)?;

    Ok(RoomMessage {
        id,
        room_id: Uuid::parse_str(&room_id_str).unwrap_or_else(|_| Uuid::nil()),
        sender,
        sender_bot_id: sender_bot_str.and_then(|s| Uuid::parse_str(&s).ok()),
        text,
        ts: parse_rfc3339_or_now(&ts_str),
    })
}
