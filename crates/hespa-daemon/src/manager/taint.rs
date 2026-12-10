//! Untrusted taint of sessions and what it does to the engine's permission mode.
//!
//! A session that ingests external content (mail, webhook payloads, feed items, calendar
//! events, GitHub issues, CI logs) is tainted before that content is enqueued. The taint is sticky: the engine keeps
//! the content in context across turns and `--resume`.
//!
//! A tainted session always runs with the untrusted MCP tool allowlist. Unless the
//! operator trusts the source with tools (`[email] trust_tools`, `[webhooks] trust_tools`,
//! `[watch] trust_tools`, `[github] trust_tools`), it also never runs with `bypassPermissions` or `acceptEdits`:
//! those modes are lowered to `manual`, so the bot asks before it runs commands or edits
//! files (the prompts show up in Needs-You). Once a session holds content from a source
//! without tool trust, it stays restricted.

use std::sync::atomic::{AtomicBool, Ordering};

use hespa_proto::PermissionMode;
use tracing::{info, warn};
use uuid::Uuid;

use super::SessionManager;

/// Where external content in a session came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaintSource {
    /// Untrusted messages from a channel bridge (email): `[email] trust_tools`.
    Channel,
    /// `POST /hooks/<job>` webhook jobs: `[webhooks] trust_tools`.
    Webhook,
    /// `feed_watch` / `calendar_watch` job runs (feed items, calendar events):
    /// `[watch] trust_tools`.
    Watch,
    /// GitHub events, untrusted Kanban tasks and CI / review follow-ups:
    /// `[github] trust_tools`.
    GitHub,
    /// A child thread of a tainted session (`thread_open`): the parent's tool trust.
    Inherit(Uuid),
    /// Anything else: tools are always restricted.
    Other,
}

/// Operator opt-ins that keep the bot's permission mode in tainted sessions.
#[derive(Debug, Default)]
pub(crate) struct SourceToolTrust {
    email: AtomicBool,
    webhooks: AtomicBool,
    watch: AtomicBool,
    github: AtomicBool,
}

/// The `trust_tools` opt-ins of `[email]`, `[webhooks]`, `[watch]` and `[github]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolTrustOptIns {
    pub email: bool,
    pub webhooks: bool,
    pub watch: bool,
    pub github: bool,
}

/// `true` for permission modes that run commands or edit files without asking.
pub(crate) const fn is_elevated(mode: PermissionMode) -> bool {
    matches!(
        mode,
        PermissionMode::BypassPermissions | PermissionMode::AcceptEdits
    )
}

/// The mode a session runs with: elevated modes drop to `manual` while `restricted`.
pub(crate) const fn restricted_mode(mode: PermissionMode, restricted: bool) -> PermissionMode {
    if restricted && is_elevated(mode) {
        PermissionMode::Manual
    } else {
        mode
    }
}

impl SessionManager {
    /// Applies the `trust_tools` opt-ins of `[email]`, `[webhooks]`, `[watch]` and
    /// `[github]`.
    pub fn set_source_tool_trust(&self, opt_ins: ToolTrustOptIns) {
        let trust = &self.source_tool_trust;
        trust.email.store(opt_ins.email, Ordering::SeqCst);
        trust.webhooks.store(opt_ins.webhooks, Ordering::SeqCst);
        trust.watch.store(opt_ins.watch, Ordering::SeqCst);
        trust.github.store(opt_ins.github, Ordering::SeqCst);
    }

    async fn source_trusts_tools(&self, source: TaintSource) -> bool {
        let trust = &self.source_tool_trust;
        match source {
            TaintSource::Channel => trust.email.load(Ordering::SeqCst),
            TaintSource::Webhook => trust.webhooks.load(Ordering::SeqCst),
            TaintSource::Watch => trust.watch.load(Ordering::SeqCst),
            TaintSource::GitHub => trust.github.load(Ordering::SeqCst),
            TaintSource::Inherit(parent) => {
                self.untrusted_sessions.lock().await.get(&parent) == Some(&true)
            }
            TaintSource::Other => false,
        }
    }

    /// Durably taints a session that is about to ingest external content from `source`.
    /// Call it *before* the content is enqueued. A session that already holds content
    /// from a source without tool trust stays restricted.
    pub async fn taint_session(&self, session_id: Uuid, source: TaintSource) {
        let trusted_source = self.source_trusts_tools(source).await;
        let (tools_trusted, newly_restricted) = {
            let mut guard = self.untrusted_sessions.lock().await;
            let before = guard.get(&session_id).copied();
            let tools_trusted = trusted_source && before.is_none_or(|t| t);
            guard.insert(session_id, tools_trusted);
            (tools_trusted, !tools_trusted && before != Some(false))
        };
        if let Err(err) = self
            .store
            .set_session_taint(session_id, Some(tools_trusted))
        {
            warn!(%session_id, error = %err, "failed to persist untrusted session taint");
        }
        if newly_restricted {
            self.restrict_warm_process(session_id).await;
        }
    }

    /// Taints a session with restricted tools (see [`Self::taint_session`]).
    pub async fn mark_session_untrusted(&self, session_id: Uuid) {
        self.taint_session(session_id, TaintSource::Other).await;
    }

    /// Explicitly lifts the untrusted taint (operator action / tests only).
    pub async fn clear_session_untrusted(&self, session_id: Uuid) {
        self.untrusted_sessions.lock().await.remove(&session_id);
        if let Err(err) = self.store.set_session_taint(session_id, None) {
            warn!(%session_id, error = %err, "failed to persist untrusted session clear");
        }
    }

    pub async fn is_session_untrusted(&self, session_id: Uuid) -> bool {
        self.untrusted_sessions
            .lock()
            .await
            .contains_key(&session_id)
    }

    /// `true` when the session is tainted and its tools are not trusted: it never runs
    /// with `bypassPermissions` or `acceptEdits`.
    pub async fn session_tools_restricted(&self, session_id: Uuid) -> bool {
        self.untrusted_sessions.lock().await.get(&session_id) == Some(&false)
    }

    /// The permission mode `session_id` runs with when its bot is set to `mode`.
    pub(crate) async fn effective_permissions(
        &self,
        session_id: Uuid,
        mode: PermissionMode,
    ) -> PermissionMode {
        restricted_mode(mode, self.session_tools_restricted(session_id).await)
    }

    /// Brings a warm engine process of a newly restricted session out of an elevated
    /// mode: live when the engine supports it, otherwise the process restarts before its
    /// next turn (`ensure_warm_process` enforces this either way).
    pub(super) async fn restrict_warm_process(&self, session_id: Uuid) {
        let handle = {
            let guard = self.warm.lock().await;
            match guard.get(&session_id) {
                Some(p) if is_elevated(p.permissions) => Some(std::sync::Arc::clone(&p.handle)),
                _ => None,
            }
        };
        let Some(handle) = handle else {
            return;
        };
        let switched = handle
            .set_permission_mode(PermissionMode::Manual)
            .await
            .is_ok();
        let mut guard = self.warm.lock().await;
        if let Some(p) = guard.get_mut(&session_id)
            && std::sync::Arc::ptr_eq(&p.handle, &handle)
        {
            if switched {
                p.permissions = PermissionMode::Manual;
                info!(%session_id, "untrusted content: engine now asks before commands and edits");
            } else {
                p.restart_when_idle = true;
            }
        }
    }
}
