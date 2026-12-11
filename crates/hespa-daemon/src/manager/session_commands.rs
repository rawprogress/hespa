use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hespa_engine::LaunchConfig;
use hespa_proto::{
    ContextRefSuggestion, EventPayload, ExportFormat, HandoffTarget, InboxMode, Session,
};
use tokio::time::timeout;
use uuid::Uuid;

use crate::db::DbError;
use crate::manager::{DaemonBroadcast, ManagerError, SessionManager};

impl SessionManager {
    /// Answers a read-only side question using an isolated ephemeral engine turn
    /// without mutating, queuing, or interrupting the active session.
    pub async fn ask_btw(&self, session_id: Uuid, question: &str) -> Result<String, ManagerError> {
        let clean_q = question.trim();
        if clean_q.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "question cannot be empty".to_owned(),
            )));
        }
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let events = self.store.replay_events(session_id, 0)?;
        let prompt =
            crate::session_ops::build_btw_prompt(&bot.name, &session.title, &events, clean_q);

        let workspace_path = session
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&bot.workspace_path));

        let bot_sandbox =
            self.store
                .get_bot_sandbox(bot.id)
                .unwrap_or(hespa_proto::BotSandboxConfig {
                    bot_id: bot.id,
                    mode: hespa_proto::SandboxMode::Off,
                    image: None,
                    network_none: false,
                });
        let default_image = self.default_sandbox_image().await;
        let sandbox_image = bot_sandbox.image.or(default_image);

        let config = LaunchConfig {
            acp: bot.acp.clone(),
            extra_env: Vec::new(),
            engine: bot.engine,
            engine_session_id: Uuid::new_v4(),
            resume: false,
            fork_from_session_id: None,
            workspace_path,
            model: bot.model.clone(),
            effort: bot.effort,
            auth_mode: bot.auth_mode.clone(),
            permissions: hespa_proto::PermissionMode::Plan,
            mcp_config_path: None,
            append_system_prompt: Some(
                "Answer this read-only side question concisely without editing files.".to_owned(),
            ),
            sandbox: bot_sandbox.mode,
            sandbox_image,
            sandbox_network_none: bot_sandbox.network_none,
            session_name: None,
            state_dir: None,
            extra_mcp_servers: Default::default(),
            antigravity_profile_dir: None,
        };

        let (handle, mut rx) = self.engine_factory.spawn(config).await?;
        if let Err(err) = handle.send_user_message(Uuid::new_v4(), &prompt).await {
            let _ = handle.stop().await;
            return Err(ManagerError::Engine(err));
        }

        let collected = timeout(BTW_TURN_TIMEOUT, async {
            let mut texts: Vec<String> = Vec::new();
            let mut result_text: Option<String> = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    EventPayload::AssistantText { text, .. } => {
                        if !text.trim().is_empty() {
                            texts.push(text.trim().to_owned());
                        }
                    }
                    EventPayload::TurnComplete {
                        result_text: rt,
                        is_error,
                        ..
                    } => {
                        result_text = rt;
                        if is_error && texts.is_empty() {
                            return Err(result_text
                                .unwrap_or_else(|| "ephemeral /btw turn failed".to_owned()));
                        }
                        break;
                    }
                    EventPayload::Error { message } => {
                        return Err(message);
                    }
                    _ => {}
                }
            }
            if !texts.is_empty() {
                Ok(texts.join("\n\n"))
            } else {
                Ok(result_text.unwrap_or_else(|| "(no response)".to_owned()))
            }
        })
        .await;

        let _ = handle.stop().await;

        match collected {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(err_msg)) => Err(ManagerError::Goal(err_msg)),
            Err(_) => Err(ManagerError::Goal(format!(
                "/btw timed out after {}s",
                BTW_TURN_TIMEOUT.as_secs()
            ))),
        }
    }

    pub async fn run_background(
        self: &Arc<Self>,
        bot_id: Uuid,
        prompt: String,
        title: Option<String>,
    ) -> Result<Session, ManagerError> {
        let clean_prompt = prompt.trim();
        if clean_prompt.is_empty() {
            return Err(ManagerError::Db(DbError::InvalidInput(
                "background prompt cannot be empty".to_owned(),
            )));
        }
        let thread_title = title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let first = clean_prompt.lines().next().unwrap_or("background").trim();
                let mut s: String = first.chars().take(48).collect();
                if first.chars().count() > 48 {
                    s.push('…');
                }
                format!("bg: {s}")
            });
        let thread = self.create_thread(bot_id, &thread_title)?;
        let ws = self.session_workspace_path(thread.id)?;
        let pb_root = self.playbooks_root().await;
        let expanded = crate::context_refs::expand_context_refs_with_playbooks(
            clean_prompt,
            &ws,
            Some(&pb_root),
        )
        .await;
        self.send_message(thread.id, Uuid::new_v4(), expanded, InboxMode::Queue)
            .await?;
        Ok(thread)
    }

    pub async fn handoff_session(
        &self,
        session_id: Uuid,
        target: HandoffTarget,
        chat_id: Option<&str>,
    ) -> Result<String, ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let events = self.store.replay_events(session_id, 0)?;
        let recap = crate::session_ops::build_handoff_recap(&bot, &session, &events);

        let (explicit_tg, explicit_dc, explicit_sl) = self.channel_configs.read().await.clone();
        let (tg, dc, sl) =
            if explicit_tg.is_some() || explicit_dc.is_some() || explicit_sl.is_some() {
                (explicit_tg, explicit_dc, explicit_sl)
            } else {
                let cfg = match self.config_path() {
                    Some(path) => crate::session_ops::load_hespa_config(path)
                        .map_err(|e| ManagerError::Handoff(format!("cannot read config: {e}")))?,
                    None => hespa_proto::HespaConfig::default(),
                };
                (cfg.telegram, cfg.discord, cfg.slack)
            };

        let (detail, chat_id) = crate::session_ops::deliver_handoff(
            &self.http_client,
            target,
            chat_id,
            &recap,
            tg.as_ref(),
            dc.as_ref(),
            sl.as_ref(),
        )
        .await
        .map_err(ManagerError::Handoff)?;

        // The chat now continues this session (bridges re-route it and send replies there).
        let channel = match target {
            HandoffTarget::Telegram => hespa_proto::ChannelKind::Telegram,
            HandoffTarget::Discord => hespa_proto::ChannelKind::Discord,
            HandoffTarget::Slack => hespa_proto::ChannelKind::Slack,
        };
        if let Err(err) = self
            .store
            .record_channel_chat(channel, &chat_id, session_id, bot.id)
        {
            tracing::warn!(%session_id, error = %err, "failed recording the handoff chat");
        }
        let _ = self.tx.send(DaemonBroadcast::ChatRetargeted {
            channel,
            chat_id,
            bot_id: bot.id,
            session_id,
        });
        self.record_audit(
            Some(bot.id),
            Some(session_id),
            "handoff",
            &format!(
                "handed off session `{}` to {}",
                session.title,
                target.as_str()
            ),
        );
        Ok(detail)
    }

    /// The chats of `channel` paired with sessions (most recent [`crate::db::MAX_CHANNEL_CHATS`],
    /// oldest first), for channel bridges that (re)connect.
    pub fn list_channel_chats(
        &self,
        channel: hespa_proto::ChannelKind,
    ) -> Result<Vec<hespa_proto::ChannelSessionChat>, ManagerError> {
        Ok(self
            .store
            .list_channel_chats(channel, crate::db::MAX_CHANNEL_CHATS)?)
    }

    /// Every identity link group.
    pub fn list_identity_links(&self) -> Result<Vec<hespa_proto::IdentityGroup>, ManagerError> {
        Ok(self.store.list_identity_groups()?)
    }

    /// Links identities into one group and broadcasts the new link list.
    pub fn link_identities(
        &self,
        identities: &[hespa_proto::IdentityRef],
    ) -> Result<hespa_proto::IdentityGroup, ManagerError> {
        let group = self.store.link_identities(identities)?;
        let names: Vec<String> = group.identities.iter().map(ToString::to_string).collect();
        self.record_audit(None, None, "identity_linked", &names.join(" "));
        let _ = self.tx.send(DaemonBroadcast::IdentityLinks(
            self.store.list_identity_groups()?,
        ));
        Ok(group)
    }

    /// Unlinks one identity and broadcasts the new link list.
    pub fn unlink_identity(
        &self,
        identity: &hespa_proto::IdentityRef,
    ) -> Result<bool, ManagerError> {
        let removed = self.store.unlink_identity(identity)?;
        if removed {
            self.record_audit(None, None, "identity_unlinked", &identity.to_string());
        }
        let _ = self.tx.send(DaemonBroadcast::IdentityLinks(
            self.store.list_identity_groups()?,
        ));
        Ok(removed)
    }

    pub fn export_session(
        &self,
        session_id: Uuid,
        format: ExportFormat,
        redact_secrets: bool,
    ) -> Result<(String, String, usize), ManagerError> {
        let session = self.store.get_session(session_id)?;
        let bot = self.store.get_bot(session.bot_id)?;
        let events = self.store.replay_events(session_id, 0)?;
        Ok(crate::session_ops::export_session_transcript(
            &bot,
            &session,
            &events,
            format,
            redact_secrets,
        ))
    }

    pub async fn complete_context_ref(
        &self,
        session_id: Uuid,
        prefix: &str,
    ) -> Result<Vec<ContextRefSuggestion>, ManagerError> {
        let ws = self.session_workspace_path(session_id)?;
        let pb_root = self.playbooks_root().await;
        Ok(crate::context_refs::complete_context_ref_with_playbooks(
            &ws,
            prefix,
            Some(&pb_root),
        ))
    }

    // =========================================================================
    // Deliverable Registry
    // =========================================================================
}

pub(super) const BTW_TURN_TIMEOUT: Duration = Duration::from_secs(60);
