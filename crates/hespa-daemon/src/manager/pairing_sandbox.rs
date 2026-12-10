use chrono::{DateTime, Utc};
use tracing::warn;
use uuid::Uuid;

use crate::db::DbError;
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

impl SessionManager {
    pub fn set_host_auth(
        &self,
        host_id: Uuid,
        auth_token_env: Option<&str>,
    ) -> Result<Option<String>, ManagerError> {
        let updated = self.store.set_host_auth(host_id, auth_token_env)?;
        let _ = self.tx.send(DaemonBroadcast::HostAuthUpdated {
            host_id,
            auth_token_env: updated.clone(),
        });
        Ok(updated)
    }

    pub async fn set_bot_sandbox(
        &self,
        bot_id: Uuid,
        mode: hespa_proto::SandboxMode,
        image: Option<&str>,
        network_none: bool,
    ) -> Result<Vec<hespa_proto::BotSandboxConfig>, ManagerError> {
        let _ = self
            .store
            .set_bot_sandbox(bot_id, mode, image, network_none)?;
        let sandboxes = self.store.list_bot_sandboxes()?;
        let _ = self
            .tx
            .send(DaemonBroadcast::BotSandboxes(sandboxes.clone()));
        self.stop_idle_bot_processes(bot_id).await?;
        self.record_audit(
            Some(bot_id),
            None,
            "bot_sandbox",
            &format!("set sandbox={} network_none={network_none}", mode.as_str()),
        );
        Ok(sandboxes)
    }

    pub fn list_bot_sandboxes(&self) -> Result<Vec<hespa_proto::BotSandboxConfig>, ManagerError> {
        Ok(self.store.list_bot_sandboxes()?)
    }

    pub fn create_pairing_code(
        &self,
        channel: hespa_proto::ChannelKind,
        external_id: &str,
        display_name: &str,
    ) -> Result<
        (
            hespa_proto::ChannelPairingCode,
            Vec<hespa_proto::ChannelPairingCode>,
        ),
        ManagerError,
    > {
        let now = Utc::now();
        let created = self
            .store
            .create_pairing_code(channel, external_id, display_name, now)?;
        let codes = self.store.list_pairing_codes(now)?;
        let _ = self.tx.send(DaemonBroadcast::PairingCodes(codes.clone()));
        self.record_audit(
            None,
            None,
            "pairing_created",
            &format!(
                "issued {} pairing code `{}` for `{}`",
                channel.as_str(),
                created.code,
                created.external_id
            ),
        );
        Ok((created, codes))
    }

    pub fn list_pairing_codes(&self) -> Result<Vec<hespa_proto::ChannelPairingCode>, ManagerError> {
        Ok(self.store.list_pairing_codes(Utc::now())?)
    }

    pub fn resolve_pairing_code(
        &self,
        code: &str,
        approved: bool,
    ) -> Result<hespa_proto::ChannelPairingCode, ManagerError> {
        let now = Utc::now();
        let entry = self.store.resolve_pairing_code(code, now)?;
        // The daemon owns the allowlist write so approvals from any client (TUI, Web, CLI,
        // channel commands) survive a restart. Rejections need no write: unpaired ids are
        // never allowlisted, and the expired/resolved code is already gone.
        let (persisted, persist_error) = if approved {
            self.persist_approved_pairing(entry.channel, &entry.external_id)
        } else {
            (false, None)
        };
        // The bridge allows the chat right away: count it in the channel status view.
        if approved && self.channels.chat_paired(entry.channel, &entry.external_id) {
            self.broadcast_channel_statuses();
        }
        let _ = self.tx.send(DaemonBroadcast::PairingResolved {
            code: entry.code.clone(),
            approved,
            channel: entry.channel,
            external_id: entry.external_id.clone(),
            persisted,
            persist_error,
        });
        if let Ok(remaining) = self.store.list_pairing_codes(now) {
            let _ = self.tx.send(DaemonBroadcast::PairingCodes(remaining));
        }
        self.record_audit(
            None,
            None,
            if approved {
                "pairing_approved"
            } else {
                "pairing_rejected"
            },
            &format!(
                "{} {} pairing `{}` for `{}`",
                if approved { "approved" } else { "rejected" },
                entry.channel.as_str(),
                entry.code,
                entry.external_id
            ),
        );
        Ok(entry)
    }

    /// Saves an approved pairing into the `config.toml` allowlist (when the daemon knows its
    /// config path). Returns `(persisted, error)`.
    pub(super) fn persist_approved_pairing(
        &self,
        channel: hespa_proto::ChannelKind,
        external_id: &str,
    ) -> (bool, Option<String>) {
        let Some(path) = self.config_path() else {
            return (false, None);
        };
        match crate::config_file::persist_pairing_allowlist(path, channel, external_id) {
            Ok(_) => (true, None),
            Err(err) => {
                warn!(
                    channel = channel.as_str(),
                    external_id,
                    error = %err,
                    "failed persisting approved pairing to config.toml"
                );
                self.record_audit(
                    None,
                    None,
                    "pairing_persist_failed",
                    &format!(
                        "could not save {} `{external_id}` to {}: {err}",
                        channel.as_str(),
                        path.display()
                    ),
                );
                (false, Some(err))
            }
        }
    }

    /// Files a channel bridge's undeliverable outbound message as an Inbox entry (and audit
    /// record) so the operator learns about it in TUI, Web and `hespa inbox`.
    #[allow(clippy::too_many_arguments)]
    pub fn report_outbound_dead_letter(
        &self,
        channel: hespa_proto::ChannelKind,
        target: &str,
        bot: Option<&str>,
        preview: &str,
        error: &str,
        attempts: u32,
        first_failed_at: DateTime<Utc>,
    ) -> Result<hespa_proto::PostfachItem, ManagerError> {
        let channel_label = channel.label();
        let target = crate::session_ops::truncate_chars(target.trim(), 80);
        let preview = crate::session_ops::truncate_chars(preview.trim(), 280);
        let error = crate::session_ops::truncate_chars(error.trim(), 300);
        let title = format!("Undelivered {channel_label} message");
        let summary = format!(
            "Gave up delivering to `{target}` after {attempts} attempts since {} UTC. \
             Last error: {error}\nMessage: {preview}",
            first_failed_at.format("%Y-%m-%d %H:%M")
        );
        self.record_audit(
            None,
            None,
            "channel_dead_letter",
            &format!("{channel_label} → `{target}`: {error}"),
        );

        let by_name = bot
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(|b| self.store.get_bot_by_name(b))
            .transpose()?
            .flatten();
        let bot = match by_name {
            Some(bot) => bot,
            None => self.store.list_bots()?.into_iter().next().ok_or_else(|| {
                DbError::InvalidInput("no bot available to file the Inbox entry".to_owned())
            })?,
        };
        self.add_postfach_as(
            bot.id,
            None,
            &title,
            &summary,
            hespa_proto::NotifyKind::Failure,
        )
    }
}
