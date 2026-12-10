//! Loopback HTTP MCP server exposing Hespa's inter-session superpowers to
//! untouched Claude Code sessions.
//!
//! Security & hygiene:
//! - Listens only on the daemon's loopback socket under `/mcp`.
//! - Every spawned Claude session receives a unique random Bearer token mapped
//!   to `(bot_id, session_id)`.
//! - Speaks standard MCP JSON-RPC 2.0 (`initialize`, `notifications/initialized`,
//!   `tools/list`, `tools/call`).
//! - Core tools are lightweight, strictly bounded, and never replace Claude
//!   Code's native tools.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use hespa_proto::{
    AuthMode, CreateBotSpec, CreateJobSpec, EngineKind, EpistemicState, EventPayload,
    EvolutionArtifactKind, EvolutionCandidateStatus, InboxMode, JobAction, JobDelivery, JobKind,
    JobRunOutcome, JobTarget, KanbanStatus, KanbanWorkspaceMode, QuotaPolicy, ReasoningEffort,
    RememberFactSpec, SandboxMode, SessionKind, SessionStatus,
};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::manager::SessionManager;

mod config_files;
mod definitions;
mod execute;
mod guards;

pub use config_files::*;
use definitions::*;
use execute::*;
use guards::*;

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

/// Maximum bot-to-bot wakeups per sender within the rolling window (prevents ping-pong loops).
const BOT_MESSAGE_BUDGET: usize = 5;
const BOT_MESSAGE_WINDOW: Duration = Duration::from_secs(10 * 60);

/// Identity bound to a per-session MCP Bearer token.
#[derive(Debug, Clone)]
pub struct McpSessionContext {
    pub bot_id: Uuid,
    pub session_id: Uuid,
}

/// Registry mapping random per-session Bearer tokens to their session context,
/// plus bot-to-bot wake-up budgets.
#[derive(Debug, Default)]
pub struct McpRegistry {
    tokens: Mutex<HashMap<String, McpSessionContext>>,
    wake_log: Mutex<HashMap<Uuid, Vec<Instant>>>,
}

impl McpRegistry {
    pub async fn issue_token(&self, bot_id: Uuid, session_id: Uuid) -> String {
        let token = format!("hsp_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut guard = self.tokens.lock().await;
        guard.insert(token.clone(), McpSessionContext { bot_id, session_id });
        token
    }

    /// Revokes exactly one token. Tokens are issued per engine process, so a late
    /// cleanup of an old process never revokes the token of its replacement.
    pub async fn revoke_token(&self, token: &str) {
        self.tokens.lock().await.remove(token);
    }

    pub async fn resolve(&self, token: &str) -> Option<McpSessionContext> {
        let guard = self.tokens.lock().await;
        guard.get(token).cloned()
    }

    /// Checks and records a Bot↔Bot wakeup against the rolling budget.
    pub async fn consume_wake_budget(&self, sender_bot_id: Uuid) -> Result<usize, String> {
        let now = Instant::now();
        let mut guard = self.wake_log.lock().await;
        let entry = guard.entry(sender_bot_id).or_default();
        entry.retain(|ts| now.duration_since(*ts) < BOT_MESSAGE_WINDOW);
        if entry.len() >= BOT_MESSAGE_BUDGET {
            return Err(format!(
                "Bot wakeup budget exhausted ({BOT_MESSAGE_BUDGET} messages per 10 minutes)"
            ));
        }
        entry.push(now);
        Ok(BOT_MESSAGE_BUDGET.saturating_sub(entry.len()))
    }
}

/// Names of every tool the loopback MCP server exposes, in `tools/list` order. The
/// harness note lists exactly these, so it can never drift from the server.
pub(crate) fn harness_tool_names() -> Vec<String> {
    match tool_definitions() {
        Value::Array(tools) => tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// Methods newer MCP clients send to negotiate the protocol revision before falling back
/// to `initialize`. Current Claude Code probes with `server/discover` (MCP revisions from
/// 2026-07-28 on); a server speaking an older revision ([`MCP_PROTOCOL_VERSION`]) answers
/// with the standard JSON-RPC "method not found" error (-32601), which the client takes
/// as the signal to use the `initialize` handshake.
fn is_version_probe(method: &str) -> bool {
    method == "server/discover"
}

/// Axum handler for `POST /mcp`.
pub async fn mcp_http_handler(
    State(manager): State<Arc<SessionManager>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(msg) = crate::server::validate_origin_header(&headers, true) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": msg }))).into_response();
    }

    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim);

    let Some(token) = token else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "missing Bearer token" })),
        )
            .into_response();
    };

    let Some(ctx) = manager.mcp_registry().resolve(token).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid or expired session token" })),
        )
            .into_response();
    };

    let id = body.get("id").cloned();
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = body.get("params").cloned().unwrap_or(Value::Null);

    debug!(session = %ctx.session_id, %method, "harness MCP request");

    // Notifications have no `id` and expect 202 Accepted with an empty HTTP body.
    if id.is_none() || method.starts_with("notifications/") {
        return StatusCode::ACCEPTED.into_response();
    }

    let response = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "hespa",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        }),
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => {
            let antigravity = manager
                .get_bot(ctx.bot_id)
                .is_ok_and(|bot| crate::manager::bot_runs_antigravity(&bot));
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": tool_definitions_for(antigravity)
                }
            })
        }
        "tools/call" => {
            let tool_name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let call_res = execute_tool(&manager, &ctx, tool_name, &args).await;
            match call_res {
                Ok(text) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }
                }),
                Err(err_text) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": err_text }],
                        "isError": true
                    }
                }),
            }
        }
        other => {
            if is_version_probe(other) {
                // Expected from newer clients: the error makes them fall back to `initialize`.
                debug!(
                    method = other,
                    "MCP version probe answered as a pre-2026-07-28 server"
                );
            } else {
                warn!(method = other, "unknown MCP method");
            }
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {other}")
                }
            })
        }
    };

    (StatusCode::OK, Json(response)).into_response()
}

#[cfg(test)]
mod tests;
