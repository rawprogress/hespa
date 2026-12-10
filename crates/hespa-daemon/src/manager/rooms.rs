use super::*;

impl SessionManager {
    pub fn list_rooms(&self) -> Result<Vec<Room>, ManagerError> {
        Ok(self.store.list_rooms()?)
    }

    pub fn create_room(&self, name: &str, bot_ids: Vec<Uuid>) -> Result<Room, ManagerError> {
        let room = self.store.create_room(name, &bot_ids)?;
        let _ = self.tx.send(DaemonBroadcast::RoomUpdated(room.clone()));
        Ok(room)
    }

    pub fn delete_room(&self, room_id: Uuid) -> Result<(), ManagerError> {
        self.store.delete_room(room_id)?;
        let _ = self.tx.send(DaemonBroadcast::RoomDeleted(room_id));
        Ok(())
    }

    pub fn list_room_messages(&self, room_id: Uuid) -> Result<Vec<RoomMessage>, ManagerError> {
        Ok(self.store.list_room_messages(room_id)?)
    }

    /// Persists a user message in a War-Room, broadcasts it, parses `@botname`
    /// mentions (or targets all room bots if none), and dispatches 1 bounded round
    /// to each targeted bot's Main session with concise recent room context.
    pub async fn send_room_message(
        self: &Arc<Self>,
        room_id: Uuid,
        text: String,
    ) -> Result<RoomMessage, ManagerError> {
        let room = self.store.get_room(room_id)?;
        let user_msg = self.store.add_room_message(room_id, "user", None, &text)?;
        let _ = self
            .tx
            .send(DaemonBroadcast::RoomMessageAdded(user_msg.clone()));

        let mut room_bots = Vec::new();
        for &bid in &room.bot_ids {
            if let Ok(bot) = self.store.get_bot(bid) {
                room_bots.push(bot);
            }
        }
        if room_bots.is_empty() {
            return Ok(user_msg);
        }

        let targets = select_room_targets(&text, &room_bots);
        let recent = self.store.recent_room_messages(room_id, 10)?;
        let participant_list = room_bots
            .iter()
            .map(|b| b.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let transcript = recent
            .iter()
            .map(|m| format!("{}: {}", m.sender, m.text))
            .collect::<Vec<_>>()
            .join("\n");

        let room_prompt = format!(
            "[War-Room \"{}\"]\nParticipants: {}\nRecent messages:\n{}\n\n\
             Reply concisely to the latest message from the user. \
             Your reply will be posted back into War-Room \"{}\".",
            room.name, participant_list, transcript, room.name
        );

        for bot in targets {
            let sessions = self.store.list_sessions(bot.id)?;
            let Some(main_session) = sessions.into_iter().find(|s| s.kind == SessionKind::Main)
            else {
                continue;
            };
            let delivery_id = Uuid::new_v4();
            {
                let mut guard = self.room_deliveries.lock().await;
                guard.insert(
                    delivery_id,
                    RoomDispatchTarget {
                        room_id,
                        bot_id: bot.id,
                        bot_name: bot.name.clone(),
                    },
                );
            }
            if let Err(err) = self
                .send_message(
                    main_session.id,
                    delivery_id,
                    room_prompt.clone(),
                    InboxMode::Queue,
                )
                .await
            {
                self.room_deliveries.lock().await.remove(&delivery_id);
                warn!(room = %room.name, bot = %bot.name, error = %err, "failed dispatching war-room message to bot");
            }
        }

        Ok(user_msg)
    }

    // =========================================================================
    // Git Worktree Actions & Turn Checkpoints (`/rewind`)
    // =========================================================================
}
